use crate::traits::{CoreError, SpeechPipeline};
use async_trait::async_trait;
use base64::Engine as _;
use orqis_protocol::AssistantSettings;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sherpa_onnx::{
    GenerationConfig, KeywordSpotter, KeywordSpotterConfig, OfflineRecognizer,
    OfflineRecognizerConfig, OfflineTts, OfflineTtsConfig, OfflineTtsKokoroModelConfig,
    OfflineTtsModelConfig, OfflineWhisperModelConfig, OnlineStream, SileroVadModelConfig,
    VadModelConfig, VoiceActivityDetector,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const ASR_MODEL: &str = "small.en";
pub const ASR_FOLDER: &str = "sherpa-onnx-whisper-small.en";
pub const ASR_FILES: [&str; 3] = [
    "small.en-encoder.int8.onnx",
    "small.en-decoder.int8.onnx",
    "small.en-tokens.txt",
];
pub const ASR_SOURCE: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-small.en/resolve/d9533f69affd85061aee349af7fea5cb2996dbbe";
pub const TTS_RULES: &str = "english-tn/english_tn.fst";
pub const KWS_FOLDER: &str = "sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01";
pub const TTS_FOLDER: &str = "kokoro-multi-lang-v1_0";
pub const VAD_FILE: &str = "silero_vad.onnx";

pub const RELEASE_BASE: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download";

pub fn voice_archive_assets() -> [(&'static str, &'static str, bool); 4] {
    [
        (
            "https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01.tar.bz2",
            KWS_FOLDER,
            true,
        ),
        (
            "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-multi-lang-v1_0.tar.bz2",
            TTS_FOLDER,
            true,
        ),
        (
            "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/english-tn.tar.bz2",
            "english-tn",
            true,
        ),
        (
            "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx",
            VAD_FILE,
            false,
        ),
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SpeechEvent {
    Wake { source: String },
    Sleep,
    SpeechStarted { started_at: f64 },
    Transcript { text: String, started_at: f64 },
    Error { error: String },
}

pub type SpeechEventCb = Arc<dyn Fn(SpeechEvent) + Send + Sync>;

fn now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Encode 16 kHz / arbitrary sample rate mono f32 samples into a standard 44-byte RIFF/WAVE PCM16 buffer.
pub fn encode_pcm16_wav(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let q = (clamped * 32767.0) as i16;
        out.extend_from_slice(&q.to_le_bytes());
    }
    out
}

pub fn minimal_silence_wav_base64() -> String {
    let samples = vec![0.0f32; 1600];
    let wav = encode_pcm16_wav(&samples, 16000);
    base64::engine::general_purpose::STANDARD.encode(wav)
}

// ===============================================================================================
// Text normalization, ASR cleanup & wake-phrase stripping (parity with speech_worker.py)
// ===============================================================================================

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn strip_paired_delimiter(text: &str, delim: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let dlen = delim.chars().count();
    while i < chars.len() {
        let rem: String = chars[i..].iter().collect();
        if let Some(rest) = rem.strip_prefix(delim) {
            if let Some(close_rel) = rest.find(delim) {
                let inner = &rest[..close_rel];
                if !inner.is_empty() {
                    out.push_str(inner);
                    let consumed_chars = dlen + inner.chars().count() + dlen;
                    i += consumed_chars;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn strip_single_emphasis(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        let ch = text[i..].chars().next().unwrap();
        if ch == '*' || ch == '_' {
            let prev_ok = if i == 0 {
                true
            } else {
                text[..i]
                    .chars()
                    .next_back()
                    .map(|p| !is_word_char(p))
                    .unwrap_or(true)
            };
            let next_start = i + ch.len_utf8();
            let next_ok = text[next_start..]
                .chars()
                .next()
                .map(|n| !n.is_whitespace())
                .unwrap_or(false);
            if prev_ok && next_ok {
                // Find matching closing delimiter on the same line.
                let mut scan = next_start;
                let mut matched_end: Option<usize> = None;
                while scan < bytes.len() {
                    let sc = text[scan..].chars().next().unwrap();
                    if sc == '\n' {
                        break;
                    }
                    if sc == ch && scan > next_start {
                        let before_close = text[..scan]
                            .chars()
                            .next_back()
                            .map(|b| !b.is_whitespace())
                            .unwrap_or(false);
                        let after_idx = scan + sc.len_utf8();
                        let after_ok = if after_idx >= bytes.len() {
                            true
                        } else {
                            text[after_idx..]
                                .chars()
                                .next()
                                .map(|a| !is_word_char(a))
                                .unwrap_or(true)
                        };
                        if before_close && after_ok {
                            matched_end = Some(scan);
                            break;
                        }
                    }
                    scan += sc.len_utf8();
                }
                if let Some(end_idx) = matched_end {
                    out.push_str(&text[next_start..end_idx]);
                    i = end_idx + ch.len_utf8();
                    continue;
                }
            }
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn spoken_text(text: &str) -> String {
    static RE_CODE_BLOCK: OnceLock<Regex> = OnceLock::new();
    static RE_LINK: OnceLock<Regex> = OnceLock::new();
    static RE_HEADING_LIST: OnceLock<Regex> = OnceLock::new();
    static RE_ORQIS: OnceLock<Regex> = OnceLock::new();

    let re_code = RE_CODE_BLOCK
        .get_or_init(|| Regex::new(r"(?s)```.*?```").expect("valid code regex"));
    let re_link = RE_LINK
        .get_or_init(|| Regex::new(r"!?\[([^\]]+)\]\([^)]*\)").expect("valid link regex"));
    let re_hl = RE_HEADING_LIST
        .get_or_init(|| Regex::new(r"(?m)^[ \t]*(?:#{1,6}[ \t]+|[-*+][ \t]+)").expect("valid hl"));
    let re_orqis = RE_ORQIS
        .get_or_init(|| Regex::new(r"(?i)\bOrq(?:ui|i)s\b").expect("valid orqis regex"));

    let t = re_code.replace_all(text, "Code is shown in the transcript.");
    let t = re_link.replace_all(&t, "$1");
    let t = strip_paired_delimiter(&t, "**");
    let t = strip_paired_delimiter(&t, "__");
    let t = strip_single_emphasis(&t);
    let t = re_hl.replace_all(&t, "");
    let t = t.replace('`', "");

    let mut translated = String::with_capacity(t.len());
    for c in t.chars() {
        match c {
            '×' | '·' => translated.push_str(" times "),
            '÷' => translated.push_str(" divided by "),
            '≈' => translated.push_str(" is approximately "),
            '−' => translated.push_str(" minus "),
            '≤' => translated.push_str(" is less than or equal to "),
            '≥' => translated.push_str(" is greater than or equal to "),
            '≠' => translated.push_str(" is not equal to "),
            _ => translated.push(c),
        }
    }

    let t = re_orqis.replace_all(&translated, "or kiss");
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn clean_transcript(text: &str) -> String {
    static RE_WORD: OnceLock<Regex> = OnceLock::new();
    let re = RE_WORD.get_or_init(|| Regex::new(r"[a-z']+").expect("valid word regex"));
    let lower = text.to_lowercase();
    let words: Vec<&str> = re.find_iter(&lower).map(|m| m.as_str()).collect();
    if words.len() >= 4 {
        let uniq: HashSet<&str> = words.iter().copied().collect();
        if uniq.len() <= 2 {
            return String::new();
        }
    }
    text.trim().to_string()
}

pub fn wake_aliases(phrase: &str) -> Vec<String> {
    if phrase.eq_ignore_ascii_case("hey orquis") {
        vec![
            phrase.to_string(),
            "Hey or kiss".to_string(),
            "Hey or keys".to_string(),
            "Hey or quees".to_string(),
            "Hey orkies".to_string(),
            "Hey orqueis".to_string(),
            "Hey orqis".to_string(),
            "Hey orcus".to_string(),
            "Hey orcas".to_string(),
            "Hey orchids".to_string(),
            "Hey or quiz".to_string(),
        ]
    } else {
        vec![phrase.to_string()]
    }
}

pub fn strip_wake_phrase(text: &str, phrase: &str, partial: bool) -> Option<String> {
    static RE_ALPHA: OnceLock<Regex> = OnceLock::new();
    let re = RE_ALPHA.get_or_init(|| Regex::new(r"[a-z]+").expect("valid alpha regex"));

    let lower = text.to_lowercase();
    let words: Vec<(String, usize)> = re
        .find_iter(&lower)
        .map(|m| (m.as_str().to_string(), m.end()))
        .collect();

    let mut aliases = wake_aliases(phrase);
    if partial {
        let tails: Vec<String> = aliases
            .iter()
            .filter_map(|a| a.split_once(' ').map(|(_, tail)| tail.to_string()))
            .collect();
        aliases.extend(tails);
        if phrase.eq_ignore_ascii_case("hey orquis") {
            aliases.push("Pay your keys".to_string());
            aliases.push("Hey your keys".to_string());
            aliases.push("Hey your kiss".to_string());
        }
    }
    aliases.sort_by_key(|a| std::cmp::Reverse(a.chars().count()));

    for alias in aliases {
        let alias_lower = alias.to_lowercase();
        let target: String = re.find_iter(&alias_lower).map(|m| m.as_str()).collect();
        if target.is_empty() {
            continue;
        }
        let max_count = words
            .len()
            .min(alias.split_whitespace().count() + 1);
        for count in 1..=max_count {
            let prefix: String = words[..count].iter().map(|(w, _)| w.as_str()).collect();
            if prefix == target {
                let end_byte = words[count - 1].1;
                // Map byte index safely (ASCII words in lower match byte offsets in ASCII prefix,
                // or slice on char boundary fallback).
                let rest = if text.is_char_boundary(end_byte) {
                    &text[end_byte..]
                } else {
                    ""
                };
                let stripped = rest
                    .trim_start_matches([' ', ',', '.', '!', '?', ':', ';'])
                    .trim();
                return Some(stripped.to_string());
            }
        }
    }
    None
}

// ===============================================================================================
// Pure-Rust SentencePiece `bpe.model` Protobuf Parser & Encoder
// ===============================================================================================

#[derive(Debug, Clone)]
pub struct SentencePieceModel {
    vocab: HashMap<String, f32>,
    model_type: u32, // 1 = UNIGRAM, 2 = BPE
    byte_fallback: bool,
    add_dummy_prefix: bool,
    remove_extra_whitespaces: bool,
    escape_whitespaces: bool,
    unk_piece: String,
    max_piece_len: usize,
}

fn read_varint(data: &[u8], pos: &mut usize) -> Result<u64, CoreError> {
    let mut val = 0u64;
    let mut shift = 0u32;
    while *pos < data.len() {
        let b = data[*pos];
        *pos += 1;
        val |= ((b & 0x7f) as u64) << shift;
        if (b & 0x80) == 0 {
            return Ok(val);
        }
        shift += 7;
        if shift >= 64 {
            return Err(CoreError::Other("Invalid protobuf varint".to_string()));
        }
    }
    Err(CoreError::Other("Truncated protobuf varint".to_string()))
}

fn read_bytes<'a>(data: &'a [u8], pos: &mut usize) -> Result<&'a [u8], CoreError> {
    let len = read_varint(data, pos)? as usize;
    if *pos + len > data.len() {
        return Err(CoreError::Other("Truncated protobuf field".to_string()));
    }
    let slice = &data[*pos..*pos + len];
    *pos += len;
    Ok(slice)
}

fn skip_field(data: &[u8], pos: &mut usize, wire_type: u64) -> Result<(), CoreError> {
    match wire_type {
        0 => {
            let _ = read_varint(data, pos)?;
            Ok(())
        }
        1 => {
            if *pos + 8 > data.len() {
                return Err(CoreError::Other("Truncated fixed64 field".to_string()));
            }
            *pos += 8;
            Ok(())
        }
        2 => {
            let _ = read_bytes(data, pos)?;
            Ok(())
        }
        5 => {
            if *pos + 4 > data.len() {
                return Err(CoreError::Other("Truncated fixed32 field".to_string()));
            }
            *pos += 4;
            Ok(())
        }
        _ => Err(CoreError::Other(format!(
            "Unsupported protobuf wire type {wire_type}"
        ))),
    }
}

impl SentencePieceModel {
    pub fn from_file(path: &Path) -> Result<Self, CoreError> {
        let bytes = std::fs::read(path)?;
        Self::from_bytes(&bytes)
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, CoreError> {
        let mut vocab = HashMap::new();
        let mut model_type = 1u32; // UNIGRAM default in SentencePiece proto
        let mut byte_fallback = false;
        let mut add_dummy_prefix = true;
        let mut remove_extra_whitespaces = true;
        let mut escape_whitespaces = true;
        let mut unk_piece = "<unk>".to_string();
        let mut max_piece_len = 1usize;

        let mut pos = 0usize;
        while pos < data.len() {
            let tag = read_varint(data, &mut pos)?;
            let field = tag >> 3;
            let wire = tag & 0x07;
            match (field, wire) {
                (1, 2) => {
                    // SentencePiece message
                    let sub = read_bytes(data, &mut pos)?;
                    let mut spos = 0usize;
                    let mut piece = String::new();
                    let mut score = 0.0f32;
                    let mut ptype = 1u32; // NORMAL
                    while spos < sub.len() {
                        let stag = read_varint(sub, &mut spos)?;
                        match (stag >> 3, stag & 0x07) {
                            (1, 2) => {
                                let b = read_bytes(sub, &mut spos)?;
                                piece = String::from_utf8_lossy(b).into_owned();
                            }
                            (2, 5) => {
                                if spos + 4 > sub.len() {
                                    return Err(CoreError::Other("Truncated piece score".to_string()));
                                }
                                score = f32::from_le_bytes([
                                    sub[spos],
                                    sub[spos + 1],
                                    sub[spos + 2],
                                    sub[spos + 3],
                                ]);
                                spos += 4;
                            }
                            (3, 0) => {
                                ptype = read_varint(sub, &mut spos)? as u32;
                            }
                            (_, sw) => skip_field(sub, &mut spos, sw)?,
                        }
                    }
                    // NORMAL (1) or USER_DEFINED (4)
                    if !piece.is_empty() && (ptype == 1 || ptype == 4) {
                        max_piece_len = max_piece_len.max(piece.len());
                        vocab.insert(piece, score);
                    }
                }
                (2, 2) => {
                    // TrainerSpec
                    let sub = read_bytes(data, &mut pos)?;
                    let mut spos = 0usize;
                    while spos < sub.len() {
                        let stag = read_varint(sub, &mut spos)?;
                        match (stag >> 3, stag & 0x07) {
                            (3, 0) => model_type = read_varint(sub, &mut spos)? as u32,
                            (35, 0) => byte_fallback = read_varint(sub, &mut spos)? != 0,
                            (45, 2) => {
                                let b = read_bytes(sub, &mut spos)?;
                                unk_piece = String::from_utf8_lossy(b).into_owned();
                            }
                            (_, sw) => skip_field(sub, &mut spos, sw)?,
                        }
                    }
                }
                (3, 2) => {
                    // NormalizerSpec
                    let sub = read_bytes(data, &mut pos)?;
                    let mut spos = 0usize;
                    while spos < sub.len() {
                        let stag = read_varint(sub, &mut spos)?;
                        match (stag >> 3, stag & 0x07) {
                            (3, 0) => add_dummy_prefix = read_varint(sub, &mut spos)? != 0,
                            (4, 0) => remove_extra_whitespaces = read_varint(sub, &mut spos)? != 0,
                            (5, 0) => escape_whitespaces = read_varint(sub, &mut spos)? != 0,
                            (_, sw) => skip_field(sub, &mut spos, sw)?,
                        }
                    }
                }
                (_, w) => skip_field(data, &mut pos, w)?,
            }
        }

        Ok(Self {
            vocab,
            model_type,
            byte_fallback,
            add_dummy_prefix,
            remove_extra_whitespaces,
            escape_whitespaces,
            unk_piece,
            max_piece_len,
        })
    }

    fn normalize(&self, text: &str) -> String {
        let mut s = if self.remove_extra_whitespaces {
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            text.to_string()
        };
        if s.is_empty() {
            return s;
        }
        if self.add_dummy_prefix && !s.starts_with(' ') {
            s.insert(0, ' ');
        }
        if self.escape_whitespaces {
            s = s.replace(' ', "\u{2581}");
        }
        s
    }

    pub fn encode(&self, text: &str) -> Vec<String> {
        let norm = self.normalize(text);
        if norm.is_empty() {
            return Vec::new();
        }
        if self.model_type == 2 {
            self.encode_bpe(&norm)
        } else {
            self.encode_unigram(&norm)
        }
    }

    fn encode_bpe(&self, norm: &str) -> Vec<String> {
        let mut symbols: Vec<String> = Vec::new();
        for ch in norm.chars() {
            let s = ch.to_string();
            if self.vocab.contains_key(&s) {
                symbols.push(s);
            } else if self.byte_fallback {
                let mut buf = [0u8; 4];
                for b in ch.encode_utf8(&mut buf).as_bytes() {
                    let tok = format!("<0x{b:02X}>");
                    symbols.push(tok);
                }
            } else {
                symbols.push(s);
            }
        }

        while symbols.len() >= 2 {
            let mut best_idx: Option<usize> = None;
            let mut best_score = f32::NEG_INFINITY;
            for i in 0..(symbols.len() - 1) {
                let merged = format!("{}{}", symbols[i], symbols[i + 1]);
                if let Some(&score) = self.vocab.get(&merged) {
                    if score > best_score {
                        best_score = score;
                        best_idx = Some(i);
                    }
                }
            }
            let Some(idx) = best_idx else {
                break;
            };
            let merged = format!("{}{}", symbols[idx], symbols[idx + 1]);
            symbols[idx] = merged;
            symbols.remove(idx + 1);
        }

        symbols
            .into_iter()
            .map(|s| {
                if self.vocab.contains_key(&s) || (self.byte_fallback && s.starts_with("<0x")) {
                    s
                } else {
                    self.unk_piece.clone()
                }
            })
            .collect()
    }

    fn encode_unigram(&self, norm: &str) -> Vec<String> {
        let n = norm.len();
        let mut best_score = vec![f64::NEG_INFINITY; n + 1];
        let mut back = vec![(0usize, String::new()); n + 1];
        best_score[0] = 0.0;

        for i in 0..n {
            if !norm.is_char_boundary(i) || !best_score[i].is_finite() {
                continue;
            }
            let max_end = (i + self.max_piece_len).min(n);
            let mut matched_any = false;
            for j in (i + 1)..=max_end {
                if !norm.is_char_boundary(j) {
                    continue;
                }
                let sub = &norm[i..j];
                if let Some(&sc) = self.vocab.get(sub) {
                    matched_any = true;
                    let cand = best_score[i] + (sc as f64);
                    if cand > best_score[j] {
                        best_score[j] = cand;
                        back[j] = (i, sub.to_string());
                    }
                }
            }
            if !matched_any {
                if let Some(ch) = norm[i..].chars().next() {
                    let next = i + ch.len_utf8();
                    let cand = best_score[i] - 100.0;
                    if cand > best_score[next] {
                        best_score[next] = cand;
                        back[next] = (i, self.unk_piece.clone());
                    }
                }
            }
        }

        let mut tokens = Vec::new();
        let mut cur = n;
        while cur > 0 {
            let (prev, tok) = &back[cur];
            tokens.push(tok.clone());
            cur = *prev;
        }
        tokens.reverse();
        tokens
    }
}

// ===============================================================================================
// Real sherpa-onnx SpeechPipeline
// ===============================================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListenMode {
    Armed,
    Listening,
}

struct SherpaEngines {
    recognizer: OfflineRecognizer,
    tts: OfflineTts,
    vad: VoiceActivityDetector,
    tokenizer: SentencePieceModel,
    kws: Option<KeywordSpotter>,
    kws_stream: Option<OnlineStream>,
}

struct SpeechState {
    mode: ListenMode,
    until: Instant,
    phrase: String,
    followup_seconds: u32,
    first: bool,
    in_speech: bool,
    utterance_start: f64,
    pending: Vec<f32>,
    generation: u64,
}

impl Default for SpeechState {
    fn default() -> Self {
        Self {
            mode: ListenMode::Armed,
            until: Instant::now(),
            phrase: "Hey Orquis".to_string(),
            followup_seconds: 30,
            first: false,
            in_speech: false,
            utterance_start: 0.0,
            pending: Vec::new(),
            generation: 0,
        }
    }
}

fn find_onnx_file(folder: &Path, needle: &str) -> Result<String, CoreError> {
    let entries = std::fs::read_dir(folder)?;
    let mut matches: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                if name.ends_with(".onnx") && name.contains(needle) {
                    matches.push(path);
                }
            }
        }
    }
    matches.sort();
    if let Some(int8) = matches
        .iter()
        .find(|p| p.file_name().and_then(|s| s.to_str()).map(|n| n.contains("int8")).unwrap_or(false))
    {
        return Ok(int8.to_string_lossy().into_owned());
    }
    matches
        .into_iter()
        .next()
        .map(|p| p.to_string_lossy().into_owned())
        .ok_or_else(|| {
            CoreError::Other(format!(
                "Missing *{needle}*.onnx model file in {}",
                folder.display()
            ))
        })
}

pub struct SherpaSpeechPipeline {
    assets_dir: PathBuf,
    on_event: SpeechEventCb,
    engines: Arc<Mutex<Option<SherpaEngines>>>,
    state: Arc<Mutex<SpeechState>>,
    asr_generation: Arc<AtomicU64>,
}

impl SherpaSpeechPipeline {
    pub fn new(assets_dir: PathBuf, on_event: SpeechEventCb) -> Self {
        Self {
            assets_dir,
            on_event,
            engines: Arc::new(Mutex::new(None)),
            state: Arc::new(Mutex::new(SpeechState::default())),
            asr_generation: Arc::new(AtomicU64::new(0)),
        }
    }

    fn build_base_engines(assets_dir: &Path) -> Result<SherpaEngines, CoreError> {
        let kws_dir = assets_dir.join(KWS_FOLDER);
        let asr_dir = assets_dir.join(ASR_FOLDER);
        let tts_dir = assets_dir.join(TTS_FOLDER);

        let mut asr_cfg = OfflineRecognizerConfig::default();
        asr_cfg.model_config.whisper = OfflineWhisperModelConfig {
            encoder: Some(find_onnx_file(&asr_dir, "encoder")?),
            decoder: Some(find_onnx_file(&asr_dir, "decoder")?),
            language: Some("en".to_string()),
            task: Some("transcribe".to_string()),
            ..Default::default()
        };
        asr_cfg.model_config.tokens = Some(
            asr_dir
                .join(format!("{ASR_MODEL}-tokens.txt"))
                .to_string_lossy()
                .into_owned(),
        );
        asr_cfg.model_config.num_threads = 4;
        let recognizer = OfflineRecognizer::create(&asr_cfg).ok_or_else(|| {
            CoreError::Other("Failed to initialize Whisper OfflineRecognizer".to_string())
        })?;

        let tts_cfg = OfflineTtsConfig {
            model: OfflineTtsModelConfig {
                kokoro: OfflineTtsKokoroModelConfig {
                    model: Some(tts_dir.join("model.onnx").to_string_lossy().into_owned()),
                    voices: Some(tts_dir.join("voices.bin").to_string_lossy().into_owned()),
                    tokens: Some(tts_dir.join("tokens.txt").to_string_lossy().into_owned()),
                    data_dir: Some(
                        tts_dir
                            .join("espeak-ng-data")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    lexicon: Some(
                        tts_dir
                            .join("lexicon-us-en.txt")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    ..Default::default()
                },
                num_threads: 3,
                provider: Some("cpu".to_string()),
                ..Default::default()
            },
            rule_fsts: Some(assets_dir.join(TTS_RULES).to_string_lossy().into_owned()),
            max_num_sentences: 1,
            ..Default::default()
        };
        let tts = OfflineTts::create(&tts_cfg)
            .ok_or_else(|| CoreError::Other("Failed to initialize Kokoro OfflineTts".to_string()))?;

        let vad_cfg = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: Some(assets_dir.join(VAD_FILE).to_string_lossy().into_owned()),
                threshold: 0.5,
                min_silence_duration: 1.0,
                min_speech_duration: 0.25,
                window_size: 512,
                max_speech_duration: 30.0,
            },
            sample_rate: 16000,
            ..Default::default()
        };
        let vad = VoiceActivityDetector::create(&vad_cfg, 60.0).ok_or_else(|| {
            CoreError::Other("Failed to initialize Silero VoiceActivityDetector".to_string())
        })?;

        let tokenizer = SentencePieceModel::from_file(&kws_dir.join("bpe.model"))?;

        Ok(SherpaEngines {
            recognizer,
            tts,
            vad,
            tokenizer,
            kws: None,
            kws_stream: None,
        })
    }

    fn configure_kws_locked(
        assets_dir: &Path,
        engines: &mut SherpaEngines,
        settings: &AssistantSettings,
    ) -> Result<(), CoreError> {
        let kws_dir = assets_dir.join(KWS_FOLDER);
        let aliases = wake_aliases(&settings.wake_phrase);
        let mut lines = Vec::with_capacity(aliases.len());
        for alias in aliases {
            let toks = engines.tokenizer.encode(&alias.to_uppercase());
            lines.push(format!("{} @orquis", toks.join(" ")));
        }
        let keywords_path = assets_dir.join("active-keywords.txt");
        std::fs::write(&keywords_path, format!("{}\n", lines.join("\n")))?;

        let mut kws_cfg = KeywordSpotterConfig::default();
        kws_cfg.model_config.transducer.encoder = Some(find_onnx_file(&kws_dir, "encoder")?);
        kws_cfg.model_config.transducer.decoder = Some(find_onnx_file(&kws_dir, "decoder")?);
        kws_cfg.model_config.transducer.joiner = Some(find_onnx_file(&kws_dir, "joiner")?);
        kws_cfg.model_config.tokens = Some(kws_dir.join("tokens.txt").to_string_lossy().into_owned());
        kws_cfg.model_config.num_threads = 1;
        kws_cfg.keywords_file = Some(keywords_path.to_string_lossy().into_owned());
        kws_cfg.keywords_threshold = settings.wake_threshold as f32;

        let kws = KeywordSpotter::create(&kws_cfg).ok_or_else(|| {
            CoreError::Other("Failed to initialize KeywordSpotter".to_string())
        })?;
        let stream = kws.create_stream();
        engines.kws = Some(kws);
        engines.kws_stream = Some(stream);
        Ok(())
    }

    fn ensure_engines_sync(&self, settings: Option<&AssistantSettings>) -> Result<(), CoreError> {
        let mut guard = self.engines.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(Self::build_base_engines(&self.assets_dir)?);
        }
        if let Some(st) = settings {
            if let Some(eng) = guard.as_mut() {
                Self::configure_kws_locked(&self.assets_dir, eng, st)?;
            }
        }
        Ok(())
    }
}

#[async_trait]
impl SpeechPipeline for SherpaSpeechPipeline {
    async fn configure(&self, settings: &AssistantSettings) -> Result<(), CoreError> {
        let settings_clone = settings.clone();
        let assets = self.assets_dir.clone();
        let engines_arc = Arc::clone(&self.engines);
        let state_arc = Arc::clone(&self.state);

        tokio::task::spawn_blocking(move || {
            let mut guard = engines_arc.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                *guard = Some(Self::build_base_engines(&assets)?);
            }
            if let Some(eng) = guard.as_mut() {
                Self::configure_kws_locked(&assets, eng, &settings_clone)?;
            }
            let mut st = state_arc.lock().unwrap_or_else(|e| e.into_inner());
            st.phrase = settings_clone.wake_phrase;
            st.followup_seconds = settings_clone.followup_seconds;
            Ok::<(), CoreError>(())
        })
        .await
        .map_err(|e| CoreError::Other(format!("Speech configure join error: {e}")))??;

        Ok(())
    }

    async fn speak(&self, text: &str, voice: u32, speed: f64) -> Result<String, CoreError> {
        let spoken = spoken_text(&text.chars().take(1600).collect::<String>());
        let assets = self.assets_dir.clone();
        let engines_arc = Arc::clone(&self.engines);

        tokio::task::spawn_blocking(move || {
            let mut guard = engines_arc.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                *guard = Some(Self::build_base_engines(&assets)?);
            }
            let eng = guard
                .as_ref()
                .ok_or_else(|| CoreError::Other("Speech TTS unavailable".to_string()))?;
            let gen_cfg = GenerationConfig {
                sid: voice as i32,
                speed: speed as f32,
                ..Default::default()
            };
            let audio = eng
                .tts
                .generate_with_config(&spoken, &gen_cfg, None::<fn(&[f32], f32) -> bool>)
                .ok_or_else(|| CoreError::Other("TTS synthesis failed".to_string()))?;
            let wav = encode_pcm16_wav(audio.samples(), audio.sample_rate().max(1) as u32);
            Ok::<String, CoreError>(base64::engine::general_purpose::STANDARD.encode(wav))
        })
        .await
        .map_err(|e| CoreError::Other(format!("TTS task failed: {e}")))?
    }

    async fn feed_audio(&self, pcm16: &[u8]) -> Result<(), CoreError> {
        if pcm16.len() > 6400 || !pcm16.len().is_multiple_of(2) {
            return Err(CoreError::BadRequest("Invalid audio frame".to_string()));
        }
        let samples: Vec<f32> = pcm16
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes(*c) as f32 / 32768.0)
            .collect();

        let engines_arc = Arc::clone(&self.engines);
        let state_arc = Arc::clone(&self.state);
        let asr_gen = Arc::clone(&self.asr_generation);
        let cb = Arc::clone(&self.on_event);
        let assets = self.assets_dir.clone();

        tokio::task::spawn_blocking(move || {
            let mut guard = engines_arc.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                let mut base = Self::build_base_engines(&assets)?;
                Self::configure_kws_locked(&assets, &mut base, &AssistantSettings::default())?;
                *guard = Some(base);
            }
            let eng = guard.as_mut().expect("engines initialized");
            if eng.kws.is_none() {
                Self::configure_kws_locked(&assets, eng, &AssistantSettings::default())?;
            }

            let mut segments_to_transcribe: Vec<(Vec<f32>, f64, bool, u64, bool)> = Vec::new();
            {
                let mut st = state_arc.lock().unwrap_or_else(|e| e.into_inner());
                if st.mode == ListenMode::Armed {
                    if let (Some(kws), Some(stream)) = (eng.kws.as_ref(), eng.kws_stream.as_ref()) {
                        stream.accept_waveform(16000, &samples);
                        while kws.is_ready(stream) {
                            kws.decode(stream);
                            if let Some(res) = kws.get_result(stream) {
                                if !res.keyword.is_empty() {
                                    st.mode = ListenMode::Listening;
                                    st.first = true;
                                    st.until = Instant::now() + Duration::from_secs(10);
                                    kws.reset(stream);
                                    cb(SpeechEvent::Wake {
                                        source: "keyword".to_string(),
                                    });
                                    break;
                                }
                            }
                        }
                    }
                }

                st.pending.extend_from_slice(&samples);

                if st.mode != ListenMode::Armed && Instant::now() > st.until && !st.in_speech {
                    st.mode = ListenMode::Armed;
                    if let Some(kws) = eng.kws.as_ref() {
                        eng.kws_stream = Some(kws.create_stream());
                    }
                    eng.vad.reset();
                    st.pending.clear();
                    cb(SpeechEvent::Sleep);
                    return Ok::<(), CoreError>(());
                }

                while st.pending.len() >= 512 {
                    let window: Vec<f32> = st.pending.drain(..512).collect();
                    eng.vad.accept_waveform(&window);
                    if eng.vad.detected() && !st.in_speech {
                        st.in_speech = true;
                        st.utterance_start = now_epoch();
                        if st.mode != ListenMode::Armed {
                            cb(SpeechEvent::SpeechStarted {
                                started_at: st.utterance_start,
                            });
                        }
                    }
                    while !eng.vad.is_empty() {
                        if let Some(seg) = eng.vad.front() {
                            let seg_samples = seg.samples().to_vec();
                            eng.vad.pop();
                            let wake_only = st.mode == ListenMode::Armed;
                            segments_to_transcribe.push((
                                seg_samples,
                                st.utterance_start,
                                st.first,
                                st.generation,
                                wake_only,
                            ));
                            st.first = false;
                            st.in_speech = false;
                            if !wake_only {
                                st.until =
                                    Instant::now() + Duration::from_secs(st.followup_seconds as u64);
                            }
                        } else {
                            break;
                        }
                    }
                }
            }

            for (seg_samples, started_at, first, gen_snapshot, wake_only) in segments_to_transcribe {
                if seg_samples.is_empty() {
                    continue;
                }
                let peak = seg_samples
                    .iter()
                    .fold(0.0f32, |acc, &s| acc.max(s.abs()));
                if peak < 0.001 {
                    continue;
                }
                let stream = eng.recognizer.create_stream();
                stream.accept_waveform(16000, &seg_samples);
                eng.recognizer.decode(&stream);
                let raw_text = stream
                    .get_result()
                    .map(|r| r.text)
                    .unwrap_or_default();
                let mut text = clean_transcript(&raw_text);
                if gen_snapshot != asr_gen.load(Ordering::SeqCst) {
                    continue;
                }

                let mut st = state_arc.lock().unwrap_or_else(|e| e.into_inner());
                if gen_snapshot != st.generation {
                    continue;
                }
                let remainder = strip_wake_phrase(&text, &st.phrase, first && !wake_only);
                if wake_only {
                    let Some(rem) = remainder else {
                        continue;
                    };
                    if st.mode == ListenMode::Armed {
                        st.mode = ListenMode::Listening;
                        st.until =
                            Instant::now() + Duration::from_secs(st.followup_seconds as u64);
                        cb(SpeechEvent::Wake {
                            source: "transcription".to_string(),
                        });
                    }
                    text = rem;
                } else if first {
                    if let Some(rem) = remainder {
                        text = rem;
                    }
                }
                if !text.is_empty() && gen_snapshot == st.generation {
                    cb(SpeechEvent::Transcript { text, started_at });
                }
            }
            Ok(())
        })
        .await
        .map_err(|e| CoreError::Other(format!("Audio processing failed: {e}")))?
    }

    async fn listen(&self, seconds: u32) -> Result<(), CoreError> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.mode = ListenMode::Listening;
        st.until = Instant::now() + Duration::from_secs(seconds as u64);
        Ok(())
    }

    async fn reset(&self) -> Result<(), CoreError> {
        self.asr_generation.fetch_add(1, Ordering::SeqCst);
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.generation += 1;
            st.mode = ListenMode::Armed;
            st.in_speech = false;
            st.pending.clear();
        }
        if let Ok(mut guard) = self.engines.lock() {
            if let Some(eng) = guard.as_mut() {
                eng.vad.reset();
                if let Some(kws) = eng.kws.as_ref() {
                    eng.kws_stream = Some(kws.create_stream());
                }
            }
        }
        Ok(())
    }

    async fn stop(&self) -> Result<(), CoreError> {
        self.reset().await?;
        let mut guard = self.engines.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
        Ok(())
    }

    fn check_assets(&self, assets_dir: &Path) -> Result<(), CoreError> {
        let rules = assets_dir.join(TTS_RULES);
        if !rules.is_file() || std::fs::metadata(&rules)?.len() == 0 {
            return Err(CoreError::Other(format!(
                "Missing TTS rules file: {}",
                rules.display()
            )));
        }
        let asr_dir = assets_dir.join(ASR_FOLDER);
        for name in ASR_FILES {
            let p = asr_dir.join(name);
            if !p.is_file() || std::fs::metadata(&p)?.len() == 0 {
                return Err(CoreError::Other(format!(
                    "Missing ASR asset: {}",
                    p.display()
                )));
            }
        }
        let vad = assets_dir.join(VAD_FILE);
        if !vad.is_file() || std::fs::metadata(&vad)?.len() == 0 {
            return Err(CoreError::Other(format!(
                "Missing VAD asset: {}",
                vad.display()
            )));
        }
        self.ensure_engines_sync(Some(&AssistantSettings::default()))?;
        let guard = self.engines.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(eng) = guard.as_ref() {
            let gen_cfg = GenerationConfig {
                sid: 3,
                speed: 1.0,
                ..Default::default()
            };
            let _ = eng
                .tts
                .generate_with_config("Ready.", &gen_cfg, None::<fn(&[f32], f32) -> bool>)
                .ok_or_else(|| CoreError::Other("TTS smoke check failed".to_string()))?;
        }
        Ok(())
    }
}

// ===============================================================================================
// FakeSpeechPipeline for `--features test-fakes`
// ===============================================================================================

#[cfg(feature = "test-fakes")]
#[derive(Debug, Default)]
pub struct FakeSpeechPipeline {
    settings: Mutex<AssistantSettings>,
}

#[cfg(feature = "test-fakes")]
impl FakeSpeechPipeline {
    pub fn new() -> Self {
        Self {
            settings: Mutex::new(AssistantSettings::default()),
        }
    }
}

#[cfg(feature = "test-fakes")]
#[async_trait]
impl SpeechPipeline for FakeSpeechPipeline {
    async fn configure(&self, settings: &AssistantSettings) -> Result<(), CoreError> {
        *self.settings.lock().unwrap_or_else(|e| e.into_inner()) = settings.clone();
        Ok(())
    }

    async fn speak(&self, _text: &str, _voice: u32, _speed: f64) -> Result<String, CoreError> {
        Ok(minimal_silence_wav_base64())
    }

    async fn feed_audio(&self, pcm16: &[u8]) -> Result<(), CoreError> {
        if pcm16.len() > 6400 || !pcm16.len().is_multiple_of(2) {
            return Err(CoreError::BadRequest("Invalid audio frame".to_string()));
        }
        Ok(())
    }

    async fn listen(&self, _seconds: u32) -> Result<(), CoreError> {
        Ok(())
    }

    async fn reset(&self) -> Result<(), CoreError> {
        Ok(())
    }

    async fn stop(&self) -> Result<(), CoreError> {
        Ok(())
    }

    fn check_assets(&self, _assets_dir: &Path) -> Result<(), CoreError> {
        Ok(())
    }
}
