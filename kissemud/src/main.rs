// SPDX-License-Identifier: MIT

//! utncemud — a TNC where there is none: TNC2 command mode on a PTY,
//! its calls placed and answered through ukza's session interface.

mod config;
mod engine;
mod pty;
mod server;
mod tnc2;

use anyhow::Context;

use config::Config;

fn main() -> anyhow::Result<()> {
    let path = std::env::args()
        .nth(1)
        .context("usage: utncemud <config.kdl>")?;
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    let config = Config::parse(&text).with_context(|| format!("parsing {path}"))?;

    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(run(config))
}

async fn run(config: Config) -> anyhow::Result<()> {
    for port in &config.ports {
        if let Err(e) = server::start_tnc_emulator(port, &config.daemon) {
            tracing::error!(
                "TNC emulator on {} failed to start: {e}",
                port.pty_path.display()
            );
        }
    }
    tracing::info!(
        "utncemud up: {} emulated TNC(s) through {}",
        config.ports.len(),
        config.daemon
    );

    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("installing the SIGTERM handler")?;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = sigterm.recv() => {}
    }
    tracing::info!("shutdown signal received");
    Ok(())
}
