//! `inza-server`: configuration from environment variables
//! ([`inza_server::config::Config::from_env`]).

use std::sync::Arc;

use inza_server::config::Config;
use inza_server::push::LogSender;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sqlx=warn,aws_config=warn,aws_smithy_runtime=warn".into()),
        )
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .init();
    let cfg = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("configuration: {e}");
            std::process::exit(2);
        }
    };
    let entry_points = inza_server::entry::entry_points();
    let (router, _state) = match inza_server::build(&cfg, &entry_points, Arc::new(LogSender)).await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("startup: {e}");
            std::process::exit(1);
        }
    };
    let addr = format!("{}:{}", cfg.bind, cfg.port);
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("bind {addr}: {e}");
            std::process::exit(1);
        }
    };
    tracing::info!(%addr, public_url = %cfg.public_url, "inza-server listening");
    let shutdown = async {
        let ctrl_c = tokio::signal::ctrl_c();
        #[cfg(unix)]
        {
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal");
            tokio::select! { _ = ctrl_c => {}, _ = term.recv() => {} }
        }
        #[cfg(not(unix))]
        let _ = ctrl_c.await;
        tracing::info!("shutting down");
    };
    if let Err(e) = axum::serve(listener, router).with_graceful_shutdown(shutdown).await {
        eprintln!("server: {e}");
        std::process::exit(1);
    }
}
