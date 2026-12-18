// SPDX-License-Identifier: ISC

#![cfg_attr(not(test), expect(dead_code))]

mod ax25;
mod config;
mod device;
mod fib;
mod interface;
mod resolve;

use anyhow::Context;

use config::Config;

#[derive(clap::Parser)]
#[command(name = "ipgated")]
struct Args {
    config: std::path::PathBuf,
}

fn main() -> anyhow::Result<()> {
    let args = <Args as clap::Parser>::parse();
    let shown = args.config.display();
    let text = std::fs::read_to_string(&args.config).with_context(|| format!("reading {shown}"))?;
    let _config = Config::parse(&text).with_context(|| format!("parsing {shown}"))?;
    Ok(())
}
