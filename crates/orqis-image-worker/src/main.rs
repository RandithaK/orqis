use orqis_protocol::WorkerEvent;

fn main() -> anyhow::Result<()> {
    let ready = WorkerEvent::Ready {
        id: None,
        pid: std::process::id(),
    };
    println!("{}", serde_json::to_string(&ready)?);
    Ok(())
}
