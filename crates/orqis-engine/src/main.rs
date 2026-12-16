use clap::Parser;
use orqis_core::config::data_dir;
use orqis_core::engine::Engine;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use tracing::{info, warn};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "orqis-engine",
    version,
    about = "Standalone Orqis HTTP/WS engine"
)]
struct Args {
    #[arg(long, env = "ORQIS_HOST", default_value = "127.0.0.1")]
    host: String,
    #[arg(long, env = "ORQIS_BACKEND_PORT", default_value_t = 8765)]
    port: u16,
    #[arg(long, env = "ORQIS_PARENT_PID")]
    parent_pid: Option<u32>,
}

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

fn init_logging() {
    let log_file = data_dir().ok().and_then(|dir| {
        let logs_dir = dir.join("logs");
        fs::create_dir_all(&logs_dir).ok()?;
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs_dir.join("engine.log"))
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

async fn wait_for_signal(mut shutdown_rx: watch::Receiver<bool>) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                info!("Received SIGINT, shutting down");
            }
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                info!("Received SIGTERM, shutting down");
            }
            _ = shutdown_rx.changed() => {
                info!("Watchdog triggered shutdown");
            }
        }
    }

    #[cfg(not(unix))]
    {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                info!("Received Ctrl+C, shutting down");
            }
            _ = shutdown_rx.changed() => {
                info!("Watchdog triggered shutdown");
            }
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_logging();
    let args = Args::parse();
    let addr: SocketAddr = format!("{}:{}", args.host, args.port).parse()?;

    let engine = Arc::new(Engine::create()?);
    engine.start().await;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let _watchdog = args.parent_pid.map(|pid| {
        info!("Watching parent PID {}", pid);
        orqis_server::spawn_parent_watchdog(pid, engine.clone(), shutdown_tx.clone())
    });

    info!("Orqis engine listening on http://{}", addr);
    if let Err(err) =
        orqis_server::serve_with_shutdown(addr, engine.clone(), wait_for_signal(shutdown_rx)).await
    {
        warn!("Server exited with error: {}", err);
        engine.stop().await;
        return Err(err);
    }

    engine.stop().await;
    info!("Orqis engine stopped cleanly");
    Ok(())
}
