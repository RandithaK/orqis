use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    point, px, size, AnyWindowHandle, AppContext as _, Bounds, TitlebarOptions, WindowBounds,
    WindowDecorations, WindowOptions,
};
use gpui_component::Root;
use orqis_app::stores::client::{on_tokio, tokio_handle};
use orqis_app::{
    close_assistant_overlay, open_assistant_overlay, AppStores, AssistantAudioBridge,
    HotkeyCommand, HotkeyManager, NativeHostBridge, PageId, SharedOverlayHandle, ShellCommand,
    StudioApp,
};
use orqis_core::engine::Engine;
use orqis_ui_kit::{register_orqis_fonts, OrqisAssetSource};
use single_instance::SingleInstance;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::EnvFilter;

#[derive(Clone)]
struct DualWriter {
    file: Arc<Mutex<Option<File>>>,
}

struct DualWriteGuard {
    file: Arc<Mutex<Option<File>>>,
}

impl Write for DualWriteGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(buf);
        if let Ok(mut guard) = self.file.lock() {
            if let Some(ref mut f) = *guard {
                let _ = f.write_all(buf);
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let _ = io::stderr().flush();
        if let Ok(mut guard) = self.file.lock() {
            if let Some(ref mut f) = *guard {
                let _ = f.flush();
            }
        }
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for DualWriter {
    type Writer = DualWriteGuard;

    fn make_writer(&'a self) -> Self::Writer {
        DualWriteGuard {
            file: self.file.clone(),
        }
    }
}

#[derive(Debug, Clone)]
struct StudioDirs {
    config: PathBuf,
    data: PathBuf,
    models: PathBuf,
}

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn is_dev_checkout() -> bool {
    PathBuf::from("configs").is_dir() && PathBuf::from("crates").is_dir()
}

fn resolve_dirs() -> StudioDirs {
    let dev = is_dev_checkout();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from));

    let config = env_path("ORQIS_CONFIG_DIR").unwrap_or_else(|| {
        if PathBuf::from("configs").is_dir() {
            return PathBuf::from("configs");
        }
        if let Some(ref exe) = exe_dir {
            for candidate in [
                exe.join("configs"),
                exe.join("../Resources/configs"),
                exe.join("../configs"),
                exe.join("../share/orqis-studio/configs"),
                exe.join("../lib/orqis-studio/configs"),
                exe.join("../lib/Orqis Studio/configs"),
            ] {
                if candidate.is_dir() {
                    return candidate;
                }
            }
        }
        for candidate in [
            PathBuf::from("/usr/share/orqis-studio/configs"),
            PathBuf::from("/usr/lib/orqis-studio/configs"),
            PathBuf::from("/usr/lib/Orqis Studio/configs"),
        ] {
            if candidate.is_dir() {
                return candidate;
            }
        }
        PathBuf::from("configs")
    });

    let app_local = dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Orqis");

    let data = env_path("ORQIS_DATA_DIR").unwrap_or_else(|| {
        if dev {
            PathBuf::from(".orqis")
        } else {
            app_local.join("data")
        }
    });

    let models = env_path("ORQIS_MODELS_DIR").unwrap_or_else(|| {
        if dev {
            PathBuf::from("models")
        } else {
            app_local.join("models")
        }
    });

    StudioDirs {
        config,
        data,
        models,
    }
}

fn init_logging(data_dir: &Path) {
    let logs_dir = data_dir.join("logs");
    let log_file = fs::create_dir_all(&logs_dir).ok().and_then(|_| {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs_dir.join("studio.log"))
            .ok()
    });
    let writer = DualWriter {
        file: Arc::new(Mutex::new(log_file)),
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(false)
        .try_init();
}

struct EmbeddedServer {
    engine: Arc<Engine>,
    cancel: CancellationToken,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl EmbeddedServer {
    async fn shutdown(&mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(3), task).await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(5), self.engine.stop()).await;
        self.engine.kill_sync();
    }
}

async fn backend_healthy(base_url: &str) -> bool {
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_millis(800))
        .build()
    {
        Ok(c) => c,
        Err(_) => return false,
    };
    let url = format!("{}/api/health", base_url.trim_end_matches('/'));
    client
        .get(url)
        .send()
        .await
        .is_ok_and(|resp| resp.status().is_success())
}

fn maybe_start_embedded_server(
    dirs: &StudioDirs,
    port: u16,
    base_url: &str,
) -> Option<EmbeddedServer> {
    if std::env::var("ORQIS_NO_BACKEND").ok().as_deref() == Some("1") {
        info!("ORQIS_NO_BACKEND=1 set; skipping embedded orqis-server startup");
        return None;
    }

    let rt = tokio_handle();
    if rt.block_on(backend_healthy(base_url)) {
        info!("Reusing running Orqis engine at {base_url}");
        return None;
    }

    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().ok()?;
    let engine =
        match Engine::create_with_dirs(dirs.config.clone(), dirs.data.clone(), dirs.models.clone())
        {
            Ok(eng) => Arc::new(eng),
            Err(err) => {
                warn!("Failed to initialize embedded Orqis engine: {err}");
                return None;
            }
        };

    rt.block_on(engine.start());
    let cancel = CancellationToken::new();
    let shutdown_fut = cancel.clone().cancelled_owned();
    let eng_for_server = engine.clone();
    let task = rt.spawn(async move {
        if let Err(err) =
            orqis_server::serve_with_shutdown(addr, eng_for_server, shutdown_fut).await
        {
            warn!("Embedded orqis-server exited with error: {err}");
        }
    });
    info!("Embedded orqis-server listening on http://{addr}");

    Some(EmbeddedServer {
        engine,
        cancel,
        task: Some(task),
    })
}

fn main() -> anyhow::Result<()> {
    let allow_multi = std::env::var("ORQIS_ALLOW_MULTI_INSTANCE").ok().as_deref() == Some("1");
    let _single_instance = if allow_multi {
        None
    } else {
        match SingleInstance::new("app.orqis.studio") {
            Ok(inst) if inst.is_single() => Some(inst),
            Ok(_) => {
                return Ok(());
            }
            Err(err) => {
                eprintln!("Single-instance check failed (continuing): {err}");
                None
            }
        }
    };

    let dirs = resolve_dirs();
    std::env::set_var("ORQIS_CONFIG_DIR", &dirs.config);
    std::env::set_var("ORQIS_DATA_DIR", &dirs.data);
    std::env::set_var("ORQIS_MODELS_DIR", &dirs.models);
    init_logging(&dirs.data);

    let port = std::env::var("ORQIS_BACKEND_PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .unwrap_or(8765);
    let backend_url = std::env::var("ORQIS_BACKEND_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("http://127.0.0.1:{port}"));

    let embedded_server = Arc::new(tokio::sync::Mutex::new(maybe_start_embedded_server(
        &dirs,
        port,
        &backend_url,
    )));

    let backend_url_for_app = backend_url.clone();
    let server_for_quit = embedded_server.clone();

    gpui_platform::application()
        .with_assets(OrqisAssetSource)
        .run(move |cx| {
            register_orqis_fonts(cx);
            gpui_component::init(cx);

            let audio = Arc::new(AssistantAudioBridge::new());
            let (bridge, mut cmd_rx) = NativeHostBridge::new(audio);
            let stores = AppStores::new(Some(backend_url_for_app), Some(Arc::new(bridge)), cx);
            stores.start_connection(cx);

            let display_size = cx
                .primary_display()
                .map(|d| d.bounds().size)
                .unwrap_or_else(|| size(px(1440.0), px(900.0)));
            let sw = display_size.width;
            let sh = display_size.height;
            let win_w = (sw * 0.94).min(px(1480.0)).max(px(1024.0).min(sw));
            let win_h = (sh * 0.94).min(px(920.0)).max(px(640.0).min(sh));

            let main_options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(win_w, win_h), cx)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Orqis Studio".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(16.0), px(18.0))),
                }),
                focus: true,
                show: true,
                is_resizable: true,
                is_minimizable: true,
                window_min_size: Some(size(px(1024.0).min(sw), px(640.0).min(sh))),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("app.orqis.studio".to_string()),
                ..Default::default()
            };

            let main_slot: Arc<Mutex<Option<AnyWindowHandle>>> = Arc::new(Mutex::new(None));
            let stores_for_win = stores.clone();
            let open_main = cx.open_window(main_options, move |window, cx| {
                let shell = cx.new(|cx| StudioApp::new(stores_for_win, cx));
                cx.new(|cx| Root::new(shell, window, cx))
            });
            let main_slot_init = main_slot.clone();
            cx.spawn(async move |cx| match open_main.await {
                Ok(handle) => {
                    if let Ok(mut guard) = main_slot_init.lock() {
                        *guard = Some(handle.into());
                    }
                }
                Err(err) => {
                    tracing::error!("Failed to open Orqis Studio main window: {err:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();

            let overlay_slot: SharedOverlayHandle = Arc::new(Mutex::new(None));

            // Route HostBridge shell commands (overlay, window controls, quit) onto GPUI main thread.
            let stores_for_cmds = stores.clone();
            let overlay_for_cmds = overlay_slot.clone();
            let main_slot_cmds = main_slot.clone();
            cx.spawn(async move |cx| loop {
                let next_cmd = on_tokio(async move {
                    let cmd = cmd_rx.recv().await;
                    (cmd_rx, cmd)
                })
                .await;
                cmd_rx = next_cmd.0;
                let Some(cmd) = next_cmd.1 else {
                    break;
                };
                match cmd {
                    ShellCommand::ShowAssistantOverlay(show) => {
                        let s = stores_for_cmds.clone();
                        let slot = overlay_for_cmds.clone();
                        cx.update(|cx| {
                            if show {
                                open_assistant_overlay(s, &slot, cx);
                            } else {
                                close_assistant_overlay(&slot, cx);
                            }
                        });
                    }
                    ShellCommand::MinimizeWindow => {
                        let handle = main_slot_cmds.lock().ok().and_then(|g| *g);
                        if let Some(h) = handle {
                            cx.update(|cx| {
                                let _ = h.update(cx, |_, w, _| w.minimize_window());
                            });
                        }
                    }
                    ShellCommand::ToggleMaximizeWindow => {
                        let handle = main_slot_cmds.lock().ok().and_then(|g| *g);
                        if let Some(h) = handle {
                            cx.update(|cx| {
                                let _ = h.update(cx, |_, w, _| w.zoom_window());
                            });
                        }
                    }
                    ShellCommand::QuitApp => {
                        cx.update(|cx| cx.quit());
                    }
                }
            })
            .detach();

            // Register global hotkeys gracefully (logs warning on Wayland/headless without failing).
            match HotkeyManager::register_default() {
                Ok(hotkey_mgr) => {
                    let stores_hk = stores.clone();
                    cx.spawn(async move |cx| {
                        let _mgr = hotkey_mgr;
                        loop {
                            cx.background_executor()
                                .timer(Duration::from_millis(50))
                                .await;
                            let cmds = _mgr.poll_events();
                            if cmds.is_empty() {
                                continue;
                            }
                            cx.update(|cx| {
                                for cmd in cmds {
                                    match cmd {
                                        HotkeyCommand::ToggleVoice => {
                                            let voice_active = stores_hk
                                                .assistant
                                                .read(cx)
                                                .status
                                                .as_ref()
                                                .is_some_and(|s| s.voice);
                                            if voice_active {
                                                let s = stores_hk.clone();
                                                stores_hk
                                                    .assistant
                                                    .update(cx, |a, cx| a.stop(&s, cx));
                                            } else {
                                                stores_hk.app.update(cx, |app, cx| {
                                                    app.set_page(PageId::Assistant, cx);
                                                });
                                                let s = stores_hk.clone();
                                                stores_hk.assistant.update(cx, |a, cx| {
                                                    a.start_voice(false, &s, cx);
                                                });
                                            }
                                        }
                                        HotkeyCommand::InterruptAssistant => {
                                            let s = stores_hk.clone();
                                            stores_hk
                                                .assistant
                                                .update(cx, |a, cx| a.interrupt(&s, cx));
                                        }
                                    }
                                }
                            });
                        }
                    })
                    .detach();
                }
                Err(msg) => {
                    warn!("{msg}");
                }
            }

            // Clean up overlay/app when main window closes.
            let overlay_for_close = overlay_slot.clone();
            let main_slot_close = main_slot.clone();
            cx.on_window_closed(move |cx, closed_id| {
                let is_main = main_slot_close
                    .lock()
                    .ok()
                    .and_then(|g| *g)
                    .is_some_and(|h| h.window_id() == closed_id);
                if is_main {
                    close_assistant_overlay(&overlay_for_close, cx);
                    #[cfg(not(target_os = "macos"))]
                    cx.quit();
                } else if let Ok(mut guard) = overlay_for_close.lock() {
                    if guard.is_some_and(|h| h.window_id() == closed_id) {
                        *guard = None;
                    }
                }
            })
            .detach();

            // Clean shutdown on app quit: stop audio and embedded orqis-server.
            let stores_quit = stores.clone();
            let overlay_for_quit = overlay_slot.clone();
            cx.on_app_quit(move |cx| {
                stores_quit.bridge.audio_close();
                close_assistant_overlay(&overlay_for_quit, cx);
                let srv = server_for_quit.clone();
                async move {
                    on_tokio(async move {
                        let mut guard = srv.lock().await;
                        if let Some(mut s) = guard.take() {
                            s.shutdown().await;
                        }
                    })
                    .await;
                }
            })
            .detach();
        });

    Ok(())
}

// Keep Bounds imported cleanly across all target configs.
const _: fn(Bounds<gpui::Pixels>) = |_| {};
