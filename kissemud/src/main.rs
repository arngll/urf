// SPDX-License-Identifier: ISC

//! utncemud — a TNC where there is none: TNC2 command mode on a PTY,
//! its calls placed and answered through ukza's session interface.

mod config;
mod engine;
mod hostmode;
mod monitor;
mod path;
mod pty;
mod server;
mod tnc;
mod tnc2;

use anyhow::Context;

use config::Config;

fn main() -> anyhow::Result<()> {
    let path = std::env::args().nth(1).context("usage: utncemud <config.kdl>")?;
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    let config = Config::parse(&text).with_context(|| format!("parsing {path}"))?;

    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let _telemetry =
            urf::telemetry::init("utncemud", &urf::telemetry::TelemetryConfig::default())?;
        run(config).await
    })
}

async fn run(config: Config) -> anyhow::Result<()> {
    for port in &config.ports {
        if let Err(e) = server::start_tnc_emulator(port, &config.daemon) {
            tracing::error!("TNC emulator on {} failed to start: {e}", port.pty_path.display());
        }
    }
    tracing::info!("utncemud up: {} emulated TNC(s) through {}", config.ports.len(), config.daemon);

    let signals =
        urf::shutdown::Signals::register().context("installing the signal handlers")?;
    signals.received().await;
    tracing::info!("shutdown signal received");
    Ok(())
}
