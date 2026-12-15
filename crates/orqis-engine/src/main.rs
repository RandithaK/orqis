use clap::Parser;
use orqis_core::engine::Engine;
use std::net::SocketAddr;
use std::sync::Arc;

#[derive(Debug, Parser)]
#[command(name = "orqis-engine", about = "Standalone Orqis HTTP/WS engine")]
struct Args {
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    #[arg(long, default_value_t = 8765)]
    port: u16,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let addr: SocketAddr = format!("{}:{}", args.host, args.port).parse()?;
    let engine = Arc::new(Engine::create()?);
    engine.start().await?;
    orqis_server::serve(addr, engine).await
}
