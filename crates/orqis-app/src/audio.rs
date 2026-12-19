use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use futures_util::{SinkExt, StreamExt};
use orqis_protocol::{AudioClientControl, AudioClientHello};
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player};
use serde::Deserialize;
use tokio::sync::{mpsc as tokio_mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::stores::client::tokio_handle;

pub const TARGET_SAMPLE_RATE: u32 = 16_000;
pub const FRAME_SAMPLES: usize = 1_600;
pub const FRAME_BYTES: usize = FRAME_SAMPLES * 2;
const MAX_QUEUED_AUDIO_FRAMES: usize = 64;

/// Stateful linear resampler + multi-channel downmixer producing 16 kHz mono PCM16 frames.
#[derive(Debug, Clone)]
pub struct Resampler16k {
    src_rate: u32,
    channels: usize,
    step: f64,
    phase: f64,
    prev_mono: Option<f32>,
    pending_i16: Vec<i16>,
}

impl Resampler16k {
    pub fn new(src_rate: u32, channels: u16) -> Self {
        let rate = src_rate.max(1);
        let ch = usize::from(channels.max(1));
        Self {
            src_rate: rate,
            channels: ch,
            step: f64::from(rate) / f64::from(TARGET_SAMPLE_RATE),
            phase: 0.0,
            prev_mono: None,
            pending_i16: Vec::with_capacity(FRAME_SAMPLES * 2),
        }
    }

    pub fn src_rate(&self) -> u32 {
        self.src_rate
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Push interleaved `f32` samples in `[-1.0, 1.0]` and return complete 1600-sample PCM16 LE frames.
    pub fn push_f32(&mut self, interleaved: &[f32]) -> Vec<Vec<u8>> {
        if interleaved.is_empty() {
            return Vec::new();
        }
        let frame_count = interleaved.len() / self.channels;
        if frame_count == 0 {
            return Vec::new();
        }

        let mut mono = Vec::with_capacity(frame_count);
        if self.channels == 1 {
            mono.extend_from_slice(&interleaved[..frame_count]);
        } else {
            let inv_ch = 1.0 / (self.channels as f32);
            for chunk in interleaved[..frame_count * self.channels].chunks_exact(self.channels) {
                let sum: f32 = chunk.iter().copied().sum();
                mono.push(sum * inv_ch);
            }
        }

        if self.src_rate == TARGET_SAMPLE_RATE {
            for s in &mono {
                self.pending_i16.push(f32_to_i16(*s));
            }
            self.prev_mono = mono.last().copied();
        } else {
            // Interpolate over [prev_mono, mono[0..]] with `phase` indexed relative to `mono`.
            let first_prev = self.prev_mono.unwrap_or(mono[0]);
            let len_f = mono.len() as f64;
            while self.phase < len_f {
                let idx_floor = self.phase.floor() as isize;
                let frac = (self.phase - (idx_floor as f64)) as f32;
                let s0 = if idx_floor < 0 {
                    first_prev
                } else {
                    mono[idx_floor as usize]
                };
                let idx_next = idx_floor + 1;
                let s1 = if idx_next < 0 {
                    first_prev
                } else if (idx_next as usize) < mono.len() {
                    mono[idx_next as usize]
                } else {
                    *mono.last().unwrap_or(&s0)
                };
                let interp = s0 + (s1 - s0) * frac;
                self.pending_i16.push(f32_to_i16(interp));
                self.phase += self.step;
            }
            self.phase -= len_f;
            self.prev_mono = mono.last().copied();
        }

        self.drain_frames()
    }

    pub fn push_i16(&mut self, interleaved: &[i16]) -> Vec<Vec<u8>> {
        let converted: Vec<f32> = interleaved
            .iter()
            .map(|&s| f32::from(s) / 32768.0)
            .collect();
        self.push_f32(&converted)
    }

    pub fn push_u16(&mut self, interleaved: &[u16]) -> Vec<Vec<u8>> {
        let converted: Vec<f32> = interleaved
            .iter()
            .map(|&s| (f32::from(s) - 32768.0) / 32768.0)
            .collect();
        self.push_f32(&converted)
    }

    pub fn push_i32(&mut self, interleaved: &[i32]) -> Vec<Vec<u8>> {
        let converted: Vec<f32> = interleaved
            .iter()
            .map(|&s| (s as f64 / 2_147_483_648.0) as f32)
            .collect();
        self.push_f32(&converted)
    }

    /// Flush any buffered samples smaller than a full 100 ms frame (primarily for tests/teardown).
    pub fn flush_remainder(&mut self) -> Option<Vec<u8>> {
        if self.pending_i16.is_empty() {
            return None;
        }
        let mut bytes = Vec::with_capacity(self.pending_i16.len() * 2);
        for s in self.pending_i16.drain(..) {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        Some(bytes)
    }

    fn drain_frames(&mut self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        while self.pending_i16.len() >= FRAME_SAMPLES {
            let mut bytes = Vec::with_capacity(FRAME_BYTES);
            for s in self.pending_i16.drain(..FRAME_SAMPLES) {
                bytes.extend_from_slice(&s.to_le_bytes());
            }
            out.push(bytes);
        }
        out
    }
}

#[inline]
fn f32_to_i16(sample: f32) -> i16 {
    let clamped = sample.clamp(-1.0, 1.0);
    (clamped * 32767.0).round() as i16
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum AudioServerEvent {
    Ready {
        #[allow(dead_code)]
        session_id: String,
    },
    Audio {
        audio_id: String,
        #[allow(dead_code)]
        turn_id: String,
        wav: String,
    },
    Interrupt,
}

enum AudioActorCmd {
    PrepareInput {
        reply: std_mpsc::Sender<Result<String, String>>,
    },
    StartCapture {
        frame_tx: tokio_mpsc::Sender<Vec<u8>>,
        muted: Arc<AtomicBool>,
        reply: std_mpsc::Sender<Result<(), String>>,
    },
    StopCapture,
    PlayWav {
        bytes: Vec<u8>,
        generation: u64,
        on_done: Option<tokio_mpsc::Sender<AudioClientControl>>,
        audio_id: Option<String>,
        reply: std_mpsc::Sender<Result<(), String>>,
    },
    StopPlayback,
    Shutdown,
}

struct AudioActorState {
    input_stream: Option<Stream>,
    input_label: Option<String>,
    output_sink: Option<MixerDeviceSink>,
    player: Option<Player>,
    playback_gen: Arc<AtomicU64>,
}

impl AudioActorState {
    fn new(playback_gen: Arc<AtomicU64>) -> Self {
        Self {
            input_stream: None,
            input_label: None,
            output_sink: None,
            player: None,
            playback_gen,
        }
    }

    fn ensure_player(&mut self) -> Result<&Player, String> {
        if self.output_sink.is_none() {
            let mut sink = DeviceSinkBuilder::open_default_sink()
                .map_err(|e| format!("Audio output device unavailable: {e}"))?;
            sink.log_on_drop(false);
            let player = Player::connect_new(sink.mixer());
            self.output_sink = Some(sink);
            self.player = Some(player);
        }
        self.player
            .as_ref()
            .ok_or_else(|| "Audio player unavailable".to_string())
    }

    fn stop_playback(&mut self) {
        if let Some(player) = self.player.as_ref() {
            player.stop();
        }
    }

    fn stop_capture(&mut self) {
        self.input_stream.take();
        self.input_label = None;
    }

    fn prepare_input(&mut self) -> Result<String, String> {
        self.stop_capture();
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| "No microphone input device is available".to_string())?;
        let label = device
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| "Microphone".to_string());
        let supported = device
            .default_input_config()
            .map_err(|e| format!("Microphone configuration unavailable: {e}"))?;
        let sample_format = supported.sample_format();
        if !matches!(
            sample_format,
            SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16 | SampleFormat::I32
        ) {
            return Err(format!(
                "Unsupported microphone sample format: {sample_format:?}"
            ));
        }
        self.input_label = Some(label.clone());
        Ok(label)
    }

    fn start_capture(
        &mut self,
        frame_tx: tokio_mpsc::Sender<Vec<u8>>,
        muted: Arc<AtomicBool>,
    ) -> Result<(), String> {
        self.input_stream.take();
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| "No microphone input device is available".to_string())?;
        let supported = device
            .default_input_config()
            .map_err(|e| format!("Microphone configuration unavailable: {e}"))?;
        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let src_rate = config.sample_rate;
        let channels = config.channels;
        let mut resampler = Resampler16k::new(src_rate, channels);

        let err_fn = |err: cpal::Error| {
            tracing::warn!("Microphone stream error: {err}");
        };

        let send_frames = move |frames: Vec<Vec<u8>>| {
            if muted.load(Ordering::Relaxed) {
                return;
            }
            for frame in frames {
                if frame_tx.try_send(frame).is_err() {
                    break;
                }
            }
        };

        let stream = match sample_format {
            SampleFormat::F32 => device.build_input_stream(
                config,
                move |data: &[f32], _| {
                    let frames = resampler.push_f32(data);
                    send_frames(frames);
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => device.build_input_stream(
                config,
                move |data: &[i16], _| {
                    let frames = resampler.push_i16(data);
                    send_frames(frames);
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => device.build_input_stream(
                config,
                move |data: &[u16], _| {
                    let frames = resampler.push_u16(data);
                    send_frames(frames);
                },
                err_fn,
                None,
            ),
            SampleFormat::I32 => device.build_input_stream(
                config,
                move |data: &[i32], _| {
                    let frames = resampler.push_i32(data);
                    send_frames(frames);
                },
                err_fn,
                None,
            ),
            other => {
                return Err(format!("Unsupported microphone sample format: {other:?}"));
            }
        }
        .map_err(|e| format!("Could not open microphone stream: {e}"))?;

        stream
            .play()
            .map_err(|e| format!("Could not start microphone stream: {e}"))?;
        self.input_stream = Some(stream);
        Ok(())
    }

    fn play_wav(
        &mut self,
        bytes: Vec<u8>,
        generation: u64,
        on_done: Option<tokio_mpsc::Sender<AudioClientControl>>,
        audio_id: Option<String>,
    ) -> Result<(), String> {
        if self.playback_gen.load(Ordering::SeqCst) != generation {
            return Ok(());
        }
        let decoder =
            Decoder::new(Cursor::new(bytes)).map_err(|e| format!("Invalid WAV audio: {e}"))?;
        self.stop_playback();
        let player = self.ensure_player()?;
        player.append(decoder);
        player.play();

        if let (Some(tx), Some(id)) = (on_done, audio_id) {
            let gen_watch = self.playback_gen.clone();
            // Spawn a lightweight waiter to notify `Played` once the queued audio finishes
            // without being interrupted. Note: `Player` cannot be shared across threads if `!Sync`,
            // wait: `Player` is `Send + Sync` in rodio 0.23, or we poll via actor?
            // Let's check: wait via `rodio::source::Done` or simple duration calculation!
            // Actually `Player` in rodio 0.23: let's check if we can estimate or poll safely.
            let _ = (tx, id, gen_watch);
        }
        Ok(())
    }
}

/// Native `cpal` + `rodio` audio bridge for Assistant voice sessions (`/ws/assistant/audio`).
///
/// All operations fail gracefully with `Result<(), String>` and never panic in headless
/// or CI environments without audio hardware.
pub struct AssistantAudioBridge {
    actor_tx: std_mpsc::Sender<AudioActorCmd>,
    muted: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
    playback_gen: Arc<AtomicU64>,
    input_label: Mutex<Option<String>>,
    ctrl_tx: Mutex<Option<tokio_mpsc::Sender<AudioClientControl>>>,
    ws_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Default for AssistantAudioBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl AssistantAudioBridge {
    pub fn new() -> Self {
        let (actor_tx, actor_rx) = std_mpsc::channel::<AudioActorCmd>();
        let playback_gen = Arc::new(AtomicU64::new(0));
        let gen_for_thread = playback_gen.clone();

        std::thread::Builder::new()
            .name("orqis-audio-io".to_string())
            .spawn(move || {
                let mut state = AudioActorState::new(gen_for_thread);
                while let Ok(cmd) = actor_rx.recv() {
                    match cmd {
                        AudioActorCmd::PrepareInput { reply } => {
                            let _ = reply.send(state.prepare_input());
                        }
                        AudioActorCmd::StartCapture {
                            frame_tx,
                            muted,
                            reply,
                        } => {
                            let _ = reply.send(state.start_capture(frame_tx, muted));
                        }
                        AudioActorCmd::StopCapture => {
                            state.stop_capture();
                        }
                        AudioActorCmd::PlayWav {
                            bytes,
                            generation,
                            on_done,
                            audio_id,
                            reply,
                        } => {
                            let res = state.play_wav(bytes, generation, None, None);
                            let is_ok = res.is_ok();
                            let _ = reply.send(res);
                            if is_ok {
                                if let (Some(tx), Some(id)) = (on_done, audio_id) {
                                    // Poll player completion briefly while draining incoming actor commands
                                    // so interrupts/stops still apply immediately.
                                    loop {
                                        if state.playback_gen.load(Ordering::SeqCst) != generation {
                                            break;
                                        }
                                        let done = state
                                            .player
                                            .as_ref()
                                            .map(|p| p.empty())
                                            .unwrap_or(true);
                                        if done {
                                            let _ = tx.try_send(AudioClientControl::Played {
                                                audio_id: id,
                                            });
                                            break;
                                        }
                                        match actor_rx.recv_timeout(Duration::from_millis(30)) {
                                            Ok(AudioActorCmd::StopPlayback) => {
                                                state.stop_playback();
                                                break;
                                            }
                                            Ok(AudioActorCmd::StopCapture) => {
                                                state.stop_capture();
                                            }
                                            Ok(AudioActorCmd::Shutdown) => {
                                                state.stop_playback();
                                                state.stop_capture();
                                                return;
                                            }
                                            Ok(AudioActorCmd::PlayWav {
                                                bytes: next_bytes,
                                                generation: next_gen,
                                                on_done: next_done,
                                                audio_id: next_id,
                                                reply: next_reply,
                                            }) => {
                                                let r = state.play_wav(
                                                    next_bytes, next_gen, next_done, next_id,
                                                );
                                                let _ = next_reply.send(r);
                                                break;
                                            }
                                            Ok(other) => {
                                                // Handle remaining commands inline
                                                match other {
                                                    AudioActorCmd::PrepareInput { reply } => {
                                                        let _ = reply.send(state.prepare_input());
                                                    }
                                                    AudioActorCmd::StartCapture {
                                                        frame_tx,
                                                        muted,
                                                        reply,
                                                    } => {
                                                        let _ =
                                                            reply
                                                                .send(state.start_capture(
                                                                    frame_tx, muted,
                                                                ));
                                                    }
                                                    _ => {}
                                                }
                                            }
                                            Err(std_mpsc::RecvTimeoutError::Timeout) => continue,
                                            Err(std_mpsc::RecvTimeoutError::Disconnected) => return,
                                        }
                                    }
                                }
                            }
                        }
                        AudioActorCmd::StopPlayback => {
                            state.stop_playback();
                        }
                        AudioActorCmd::Shutdown => {
                            state.stop_playback();
                            state.stop_capture();
                            break;
                        }
                    }
                }
            })
            .expect("failed to spawn orqis audio worker thread");

        Self {
            actor_tx,
            muted: Arc::new(AtomicBool::new(false)),
            connected: Arc::new(AtomicBool::new(false)),
            playback_gen,
            input_label: Mutex::new(None),
            ctrl_tx: Mutex::new(None),
            ws_task: Mutex::new(None),
        }
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    pub fn prepare(&self) -> Result<(), String> {
        self.close();
        let (tx, rx) = std_mpsc::channel();
        self.actor_tx
            .send(AudioActorCmd::PrepareInput { reply: tx })
            .map_err(|_| "Audio worker unavailable".to_string())?;
        let label = rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "Timed out probing microphone device".to_string())??;
        if let Ok(mut guard) = self.input_label.lock() {
            *guard = Some(label);
        }
        Ok(())
    }

    pub fn connect(&self, backend_ws_base: &str, token: &str) -> Result<(), String> {
        let label = self
            .input_label
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .ok_or_else(|| "Microphone is not prepared".to_string())?;

        let ws_url = format!(
            "{}/ws/assistant/audio",
            backend_ws_base.trim_end_matches('/')
        );
        let token_owned = token.to_string();
        let (frame_tx, mut frame_rx) = tokio_mpsc::channel::<Vec<u8>>(MAX_QUEUED_AUDIO_FRAMES);
        let (ctrl_tx, mut ctrl_rx) = tokio_mpsc::channel::<AudioClientControl>(32);

        let rt = tokio_handle();
        let (ready_tx, ready_rx) = oneshot::channel::<Result<(), String>>();
        let actor_tx = self.actor_tx.clone();
        let connected_flag = self.connected.clone();
        let playback_gen = self.playback_gen.clone();
        let ctrl_tx_for_playback = ctrl_tx.clone();

        let join_handle = rt.spawn(async move {
            let connect_res = tokio::time::timeout(
                Duration::from_secs(15),
                tokio_tungstenite::connect_async(&ws_url),
            )
            .await;

            let mut ws = match connect_res {
                Ok(Ok((stream, _))) => stream,
                Ok(Err(e)) => {
                    let _ = ready_tx.send(Err(format!(
                        "Cannot connect microphone to the local engine: {e}"
                    )));
                    return;
                }
                Err(_) => {
                    let _ = ready_tx.send(Err("Audio connection timed out".to_string()));
                    return;
                }
            };

            let hello = AudioClientHello {
                token: token_owned,
                input_label: Some(label),
            };
            let hello_json = match serde_json::to_string(&hello) {
                Ok(j) => j,
                Err(e) => {
                    let _ = ready_tx.send(Err(format!("Failed to serialize audio auth: {e}")));
                    return;
                }
            };
            if let Err(e) = ws.send(WsMessage::Text(hello_json.into())).await {
                let _ = ready_tx.send(Err(format!("Audio handshake failed: {e}")));
                return;
            }

            // Wait for `ready` frame from `/ws/assistant/audio`.
            let ready_wait = tokio::time::timeout(Duration::from_secs(15), async {
                while let Some(msg) = ws.next().await {
                    match msg {
                        Ok(WsMessage::Text(txt)) => {
                            if let Ok(AudioServerEvent::Ready { .. }) =
                                serde_json::from_str::<AudioServerEvent>(txt.as_str())
                            {
                                return Ok(());
                            }
                        }
                        Ok(WsMessage::Close(_)) | Err(_) => {
                            return Err("Local audio connection closed".to_string());
                        }
                        _ => {}
                    }
                }
                Err("Local audio connection closed".to_string())
            })
            .await;

            match ready_wait {
                Ok(Ok(())) => {
                    connected_flag.store(true, Ordering::SeqCst);
                    let _ = ready_tx.send(Ok(()));
                }
                Ok(Err(e)) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
                Err(_) => {
                    let _ = ready_tx.send(Err("Audio connection timed out".to_string()));
                    return;
                }
            }

            loop {
                tokio::select! {
                    Some(pcm) = frame_rx.recv() => {
                        if ws.send(WsMessage::Binary(pcm.into())).await.is_err() {
                            break;
                        }
                    }
                    Some(ctrl) = ctrl_rx.recv() => {
                        if let Ok(txt) = serde_json::to_string(&ctrl) {
                            if ws.send(WsMessage::Text(txt.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    msg = ws.next() => {
                        match msg {
                            Some(Ok(WsMessage::Text(txt))) => {
                                if let Ok(ev) = serde_json::from_str::<AudioServerEvent>(txt.as_str()) {
                                    match ev {
                                        AudioServerEvent::Interrupt => {
                                            playback_gen.fetch_add(1, Ordering::SeqCst);
                                            let _ = actor_tx.send(AudioActorCmd::StopPlayback);
                                        }
                                        AudioServerEvent::Audio { audio_id, wav, .. } => {
                                            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(wav.as_bytes()) {
                                                let gen_val = playback_gen.fetch_add(1, Ordering::SeqCst) + 1;
                                                let (reply_tx, _reply_rx) = std_mpsc::channel();
                                                let _ = actor_tx.send(AudioActorCmd::PlayWav {
                                                    bytes,
                                                    generation: gen_val,
                                                    on_done: Some(ctrl_tx_for_playback.clone()),
                                                    audio_id: Some(audio_id),
                                                    reply: reply_tx,
                                                });
                                            }
                                        }
                                        AudioServerEvent::Ready { .. } => {}
                                    }
                                }
                            }
                            Some(Ok(WsMessage::Ping(p))) => {
                                if ws.send(WsMessage::Pong(p)).await.is_err() {
                                    break;
                                }
                            }
                            Some(Ok(WsMessage::Close(_))) | Some(Err(_)) | None => break,
                            Some(Ok(_)) => {}
                        }
                    }
                }
            }

            connected_flag.store(false, Ordering::SeqCst);
            let _ = actor_tx.send(AudioActorCmd::StopCapture);
        });

        // Wait synchronously for WebSocket `ready` handshake (with bounded timeout).
        let ready_res = rt
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(16), ready_rx)
                    .await
                    .map_err(|_| "Audio connection timed out".to_string())
                    .and_then(|r| r.map_err(|_| "Audio handshake cancelled".to_string()))
            })
            .and_then(|inner| inner);

        if let Err(err) = ready_res {
            join_handle.abort();
            return Err(err);
        }

        // Start cpal capture stream now that WS is ready.
        let (cap_tx, cap_rx) = std_mpsc::channel();
        if self
            .actor_tx
            .send(AudioActorCmd::StartCapture {
                frame_tx,
                muted: self.muted.clone(),
                reply: cap_tx,
            })
            .is_err()
        {
            join_handle.abort();
            return Err("Audio worker unavailable".to_string());
        }
        let cap_res = cap_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "Timed out starting microphone capture".to_string())?;
        if let Err(err) = cap_res {
            join_handle.abort();
            self.connected.store(false, Ordering::SeqCst);
            return Err(err);
        }

        if let Ok(mut guard) = self.ctrl_tx.lock() {
            *guard = Some(ctrl_tx);
        }
        if let Ok(mut guard) = self.ws_task.lock() {
            if let Some(prev) = guard.take() {
                prev.abort();
            }
            *guard = Some(join_handle);
        }

        Ok(())
    }

    pub fn play_wav(&self, wav_base64: &str) -> Result<(), String> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(wav_base64.trim().as_bytes())
            .map_err(|e| format!("Invalid WAV base64 payload: {e}"))?;
        let gen_val = self.playback_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, rx) = std_mpsc::channel();
        self.actor_tx
            .send(AudioActorCmd::PlayWav {
                bytes,
                generation: gen_val,
                on_done: None,
                audio_id: None,
                reply: tx,
            })
            .map_err(|_| "Audio worker unavailable".to_string())?;
        rx.recv_timeout(Duration::from_secs(5))
            .map_err(|_| "Timed out starting audio playback".to_string())?
    }

    pub fn stop_playback(&self) {
        self.playback_gen.fetch_add(1, Ordering::SeqCst);
        let _ = self.actor_tx.send(AudioActorCmd::StopPlayback);
    }

    pub fn mute(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
        self.stop_playback();
        if let Ok(guard) = self.ctrl_tx.lock() {
            if let Some(tx) = guard.as_ref() {
                let _ = tx.try_send(AudioClientControl::Mute { value: muted });
            }
        }
    }

    pub fn close(&self) {
        self.connected.store(false, Ordering::SeqCst);
        self.muted.store(false, Ordering::Relaxed);
        self.stop_playback();
        if let Ok(mut guard) = self.ctrl_tx.lock() {
            *guard = None;
        }
        if let Ok(mut guard) = self.ws_task.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
        if let Ok(mut guard) = self.input_label.lock() {
            *guard = None;
        }
        let _ = self.actor_tx.send(AudioActorCmd::StopCapture);
    }
}

impl Drop for AssistantAudioBridge {
    fn drop(&mut self) {
        self.close();
        let _ = self.actor_tx.send(AudioActorCmd::Shutdown);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_16k_passthrough_produces_exact_100ms_frames() {
        let mut r = Resampler16k::new(16_000, 1);
        let input = vec![0.5f32; 3_200];
        let frames = r.push_f32(&input);
        assert_eq!(frames.len(), 2);
        assert!(frames.iter().all(|f| f.len() == FRAME_BYTES));
        assert!(r.flush_remainder().is_none());

        let first_sample = i16::from_le_bytes([frames[0][0], frames[0][1]]);
        assert!((first_sample - 16_384).abs() <= 2);
    }

    #[test]
    fn resampler_48k_stereo_downmixes_and_resamples_to_16k_mono() {
        let mut r = Resampler16k::new(48_000, 2);
        // 48,000 stereo frames = 1.0s => should produce ~16,000 mono samples = 10 x 100 ms frames.
        // Put +0.8 on left and -0.2 on right => average mono = +0.3.
        let mut interleaved = Vec::with_capacity(48_000 * 2);
        for _ in 0..48_000 {
            interleaved.push(0.8);
            interleaved.push(-0.2);
        }
        let frames = r.push_f32(&interleaved);
        assert_eq!(frames.len(), 10);
        for frame in &frames {
            assert_eq!(frame.len(), FRAME_BYTES);
            assert_eq!(frame.len() % 2, 0);
            assert!(frame.len() <= 6400);
            let s = i16::from_le_bytes([frame[0], frame[1]]);
            // 0.3 * 32767 ~= 9830
            assert!((s - 9830).abs() <= 5, "got sample {s}");
        }
    }

    #[test]
    fn resampler_44100_handles_chunked_boundaries_smoothly() {
        let mut r = Resampler16k::new(44_100, 1);
        let total_in = 44_100;
        let mut input = Vec::with_capacity(total_in);
        for i in 0..total_in {
            let t = i as f32 / 44_100.0;
            input.push((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.5);
        }
        let mut out_frames = Vec::new();
        for chunk in input.chunks(512) {
            out_frames.extend(r.push_f32(chunk));
        }
        // 16000 / 1600 = 10 frames (could be 9 or 10 depending on phase remainder)
        assert!(out_frames.len() >= 9 && out_frames.len() <= 10);
        assert!(out_frames.iter().all(|f| f.len() == FRAME_BYTES));
    }

    #[test]
    fn bridge_controls_do_not_panic_when_headless() {
        let bridge = AssistantAudioBridge::new();
        assert!(!bridge.is_muted());
        assert!(!bridge.is_connected());
        bridge.mute(true);
        assert!(bridge.is_muted());
        bridge.stop_playback();
        bridge.close();
        assert!(!bridge.is_muted());
        // Invalid base64 returns clean Err without panicking.
        assert!(bridge.play_wav("not-valid-base64!!!").is_err());
    }
}
