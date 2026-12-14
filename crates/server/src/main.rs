use lichtsaal_server::{Config, Server};

fn main() -> anyhow::Result<()> {
    // `lichtsaal-server mcp` connects an assistant to the server that is already running.
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("mcp")) {
        return lichtsaal_server::mcp::stdio();
    }
    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(run())
}

async fn run() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())).init();
    let config = Config::from_env()?;
    let (data, ui) = (config.data_dir.clone(), config.ui_dir.clone());
    let server = Server::start(config).await?;
    println!("Lichtsaal is running at http://localhost:{}", server.addr.port());
    println!("  Guest {} • Household {} • Owner {}", server.pairing.remote, server.pairing.household, server.pairing.admin);
    println!("  settings: {}\n  media:    {}", data.display(), server.media_root.display());
    if ui.is_none() {
        println!("  web UI not found (run `pnpm build`); serving the API only");
    }
    tokio::signal::ctrl_c().await?;
    server.shutdown().await;
    Ok(())
}
