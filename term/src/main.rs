// SPDX-License-Identifier: ISC

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use tokio::process::{Child, Command};
use tokio::sync::broadcast;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use stationd_session::program::{Attached, Attachment};
use stationd_session::pty;
use urf::circuit::{Idle, IdleLimit, Outbound, Output, Pumped, Sender};
use urf::packetd::handed::Call;
use urf::stationd::variables::{CONFIG, HANDED};
use urf_term::far_end::{FarEnd, Input};

mod arguments;

use arguments::{Arguments, Attach};

const TERMINAL: &str = "URF_TERMINAL";
const GRACE: Duration = Duration::from_secs(5);
const ASKED_EVERY: Duration = Duration::from_millis(500);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let arguments = Arguments::parse(std::env::args_os().skip(1))?;
    let config = std::env::var_os(CONFIG).with_context(|| format!("{CONFIG} is unset"))?;
    let idle_limit = urf_config::load(Path::new(&config))?.station.idle_limit;
    let connection = urf::stationd::handed_connection()?;
    let (monitor, _) = broadcast::channel(1);
    let Call { circuit, over, protocol: _client, .. } = Call::answer(connection, monitor).await?;
    let (ours, mut child) = match start(&arguments) {
        Ok(started) => started,
        Err(why) => {
            let _ = circuit.hang_up(Instant::now(), idle_limit).await;
            anyhow::bail!("cannot run {}: {why}", arguments.program.display());
        }
    };
    let caller = Caller {
        sender: circuit.sender(),
        outbound: circuit.outbound(),
        pumped: ours.pump(circuit),
        over,
        idle_limit,
    };
    let ended = caller.until_exit(&mut child).await;
    let _ = caller.hang_up().await;
    ended.context("cannot learn how the program ended")
}

fn start(arguments: &Arguments) -> std::io::Result<(Attached, Child)> {
    let mut command = Command::new(&arguments.program);
    command.args(&arguments.args).env_remove(HANDED).env_remove(TERMINAL);
    let Attachment { ours, program } = match arguments.attach {
        Attach::Socket => Attachment::socket()?,
        Attach::Pty { signals } => {
            let far_end = FarEnd { input: Input::Line };
            command.env(TERMINAL, far_end.to_string());
            Attachment::terminal(pty::Settings { signals, echo: false })?
        }
    };
    program.attach(&mut command)?;
    Ok((ours, command.spawn()?))
}

struct Caller {
    sender: Sender,
    outbound: Option<Arc<dyn Outbound>>,
    pumped: Pumped,
    over: CancellationToken,
    idle_limit: IdleLimit,
}

impl Caller {
    async fn until_exit(&self, child: &mut Child) -> std::io::Result<()> {
        let ended = tokio::select! {
            ended = child.wait() => ended,
            () = self.gone() => {
                self.pumped.hang_up();
                stationd_session::child::wait_then_terminate(child, GRACE).await
            }
        };
        ended.map(drop)
    }

    async fn gone(&self) {
        let over = async {
            self.over.cancelled().await;
            tokio::time::sleep(GRACE).await;
        };
        tokio::select! {
            () = self.pumped.hung_up.cancelled() => {}
            () = over => {}
        }
    }

    async fn hang_up(mut self) -> Result<(), Idle> {
        self.pumped.exited.cancel();
        let output = || Output::of(self.outbound.clone());
        let mut last_activity = Instant::now();
        let takes_nothing = async {
            while output().delivered(&mut last_activity, self.idle_limit).await.is_ok() {
                tokio::time::sleep(ASKED_EVERY).await;
            }
        };
        tokio::select! {
            _ = &mut self.pumped.done => {}
            () = takes_nothing => {}
        }
        self.pumped.hang_up();
        self.sender.hang_up(output(), self.over.cancelled(), last_activity, self.idle_limit).await
    }
}

#[cfg(test)]
mod tests;
