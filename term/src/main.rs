// SPDX-License-Identifier: ISC

use std::num::{NonZeroU32, NonZeroUsize};
use std::time::Duration;

use anyhow::Context as _;
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, oneshot};
use tokio_util::sync::CancellationToken;

use stationd_session::program::{Attached, Attachment};
use stationd_session::pty;
use urf::circuit::{Gathering, Pumped};
use urf::packetd::handed::Call;
use urf::stationd::variables::HANDED;
use urf_term::far_end::{FarEnd, Input};

mod arguments;

use arguments::{Arguments, Attach};

const TERMINAL: &str = "URF_TERMINAL";
const GRACE: Duration = Duration::from_secs(5);
const PACLEN_WITHIN: Duration = Duration::from_secs(2);
const GATHER_WITHIN: Duration = Duration::from_millis(250);
const MOST_GATHERED: NonZeroUsize = NonZeroUsize::new(16 * 1024).unwrap();

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let arguments = Arguments::parse(std::env::args_os().skip(1))?;
    let connection = urf::stationd::handed_connection()?;
    let (monitor, _) = broadcast::channel(1);
    let Call { circuit, over, paclen, protocol: _client, .. } =
        Call::answer(connection, monitor).await?;
    let paclen = known(paclen).await;
    let (ours, child) = match start(&arguments, paclen) {
        Ok(started) => started,
        Err(why) => {
            drop(circuit);
            over.cancelled().await;
            anyhow::bail!("cannot run {}: {why}", arguments.program.display());
        }
    };
    let ended = carry(child, ours.pump_gathered(circuit, gathering(paclen)), &over).await;
    over.cancelled().await;
    ended.context("cannot learn how the program ended")
}

async fn known(paclen: oneshot::Receiver<u32>) -> Option<NonZeroU32> {
    let paclen = tokio::time::timeout(PACLEN_WITHIN, paclen).await.ok()?.ok()?;
    NonZeroU32::new(paclen)
}

fn gathering(paclen: Option<NonZeroU32>) -> Gathering {
    let limit = paclen.and_then(|paclen| paclen.try_into().ok()).unwrap_or(MOST_GATHERED);
    Gathering { limit, delay: GATHER_WITHIN }
}

fn start(arguments: &Arguments, paclen: Option<NonZeroU32>) -> std::io::Result<(Attached, Child)> {
    let mut command = Command::new(&arguments.program);
    command.args(&arguments.args).env_remove(HANDED).env_remove(TERMINAL);
    let Attachment { ours, program } = match arguments.attach {
        Attach::Socket => Attachment::socket()?,
        Attach::Pty { signals } => {
            let far_end = FarEnd { input: Input::Line, paclen };
            command.env(TERMINAL, far_end.to_string());
            Attachment::terminal(pty::Settings { signals, echo: false })?
        }
    };
    program.attach(&mut command)?;
    Ok((ours, command.spawn()?))
}

async fn carry(
    mut child: Child,
    mut pumped: Pumped,
    over: &CancellationToken,
) -> std::io::Result<()> {
    let ended = tokio::select! {
        ended = child.wait() => ended,
        () = gone(over, &pumped.hung_up) => {
            pumped.hang_up();
            stationd_session::child::wait_then_terminate(&mut child, GRACE).await
        }
    };
    pumped.exited.cancel();
    let _ = (&mut pumped.done).await;
    pumped.hang_up();
    ended.map(drop)
}

async fn gone(over: &CancellationToken, hung_up: &CancellationToken) {
    over.cancelled().await;
    let _ = tokio::time::timeout(GRACE, hung_up.cancelled()).await;
}

#[cfg(test)]
mod tests;
