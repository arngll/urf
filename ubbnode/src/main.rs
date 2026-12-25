// SPDX-License-Identifier: ISC

use anyhow::Context as _;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = ubbnode::program::Mode::parse(&args)?;
    let caller = ubbnode::program::Caller::from_environment()
        .context("ubbnode runs one session, as stationd starts it")?;
    ubbnode::program::run(mode, caller).await
}
