// SPDX-License-Identifier: ISC

use std::process::ExitStatus;
use std::time::Duration;

use tokio::process::Child;

pub async fn terminate(child: &mut Child, grace: Duration) -> std::io::Result<ExitStatus> {
    if let Some(pid) =
        child.id().and_then(|pid| rustix::process::Pid::from_raw(i32::try_from(pid).ok()?))
    {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
    if let Ok(ended) = tokio::time::timeout(grace, child.wait()).await {
        return ended;
    }
    child.start_kill()?;
    child.wait().await
}

pub async fn wait_then_terminate(
    child: &mut Child,
    grace: Duration,
) -> std::io::Result<ExitStatus> {
    match tokio::time::timeout(grace, child.wait()).await {
        Ok(ended) => ended,
        Err(_) => terminate(child, grace).await,
    }
}

#[cfg(test)]
mod tests;
