// SPDX-License-Identifier: ISC

//! kissemud emulates a TNC on a PTY, in TNC2 command mode or WA8DED
//! hostmode, and places its calls through packetd's session interface.

mod config;
mod hostmode;
mod packetd;
mod path;
mod pty;
mod server;
mod tnc;
mod tnc2;

use anyhow::Context;

use config::Config;

#[derive(clap::Parser)]
#[command(name = "kissemud")]
struct Args {
    config: std::path::PathBuf,
    #[arg(long, help = "Check the configuration, say what would run, and exit")]
    check: bool,
}

fn main() -> anyhow::Result<()> {
    let args = <Args as clap::Parser>::parse();
    let config = urf::kdl::read(&args.config, Config::parse)?;
    if args.check {
        println!("{}", config.summary().join("\n"));
        return Ok(());
    }

    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let _telemetry =
            urf::telemetry::init("kissemud", &urf::telemetry::TelemetryConfig::default())?;
        run(config).await
    })
}

async fn run(config: Config) -> anyhow::Result<()> {
    for port in &config.ports {
        if let Err(e) = server::start_tnc_emulator(port, &config.daemon) {
            tracing::error!("TNC emulator on {} failed to start: {e}", port.pty_path.display());
        }
    }
    tracing::info!("kissemud up: {} emulated TNC(s) through {}", config.ports.len(), config.daemon);

    let signals = urf::shutdown::Signals::register().context("installing the signal handlers")?;
    signals.received().await;
    tracing::info!("shutdown signal received");
    Ok(())
}
