// SPDX-License-Identifier: ISC

use std::io::Write;
use std::num::NonZeroU32;
use std::time::Duration;

use anyhow::bail;
use bytes::Bytes;
use urf::ax25::wire::{Test, Tested};
use urf::dial;

use super::remote::{Bound, Remote};

const BETWEEN_TESTS: Duration = Duration::from_secs(1);
const FIRST_PRINTABLE: u8 = b'!';
const LAST_PRINTABLE: u8 = b'~';

#[derive(clap::Args)]
pub(crate) struct Command {
    #[command(flatten)]
    pub(crate) remote: Remote,
    #[arg(long, value_name = "N", default_value = "3")]
    pub(crate) count: NonZeroU32,
    #[arg(long, value_name = "OCTETS", default_value = "64")]
    pub(crate) size: u16,
}

impl Command {
    pub(crate) async fn run(
        self,
        server: &dial::Address,
        out: &mut impl Write,
    ) -> anyhow::Result<()> {
        let bound = self.remote.bound(server).await?;
        let mut times = Vec::new();
        for number in 1..=self.count.get() {
            if number > 1 {
                tokio::time::sleep(BETWEEN_TESTS).await;
            }
            let test = self.numbered(number)?;
            let sent = test.info.clone();
            let tested = self.answer_to(test, &bound).await?;
            writeln!(out, "{number}: {}", outcome(&sent, tested.as_ref(), self.remote.timeout))?;
            out.flush()?;
            times.extend(tested.map(|tested| tested.elapsed));
        }
        writeln!(out, "{}", summary(self.count, &times))?;
        if times.is_empty() {
            bail!("{} did not answer on {}", self.remote.address, self.remote.port);
        }
        Ok(())
    }

    fn numbered(&self, number: u32) -> anyhow::Result<Test> {
        Ok(Test {
            port: self.remote.port.clone(),
            source: self.remote.from,
            destination: self.remote.address,
            via: self.remote.path()?,
            info: pattern(number, self.size),
            mode: None,
        })
    }

    async fn answer_to(&self, test: Test, bound: &Bound) -> anyhow::Result<Option<Tested>> {
        match tokio::time::timeout(self.remote.timeout, bound.client.test(test)).await {
            Ok(tested) => Ok(Some(tested?)),
            Err(_) => Ok(None),
        }
    }
}

pub(crate) fn pattern(number: u32, size: u16) -> Bytes {
    let text = (FIRST_PRINTABLE..=LAST_PRINTABLE).cycle();
    format!("{number} ").into_bytes().into_iter().chain(text).take(size.into()).collect()
}

pub(crate) fn outcome(sent: &Bytes, tested: Option<&Tested>, timeout: Duration) -> String {
    let Some(Tested { info, elapsed, .. }) = tested else {
        return format!("no answer within {timeout:?}");
    };
    let (sent_octets, back) = (sent.len(), info.len());
    let time = elapsed.as_secs_f64();
    if info == sent {
        format!("{back} octets back in {time:.3} s")
    } else if info.is_empty() {
        format!("0 octets back in {time:.3} s: the answer is empty, and {sent_octets} were sent")
    } else {
        format!("{back} octets back in {time:.3} s: they differ from the {sent_octets} sent")
    }
}

pub(crate) fn summary(sent: NonZeroU32, times: &[Duration]) -> String {
    let (Some(least), Some(greatest)) = (times.iter().min(), times.iter().max()) else {
        return format!("{sent} sent, 0 answered");
    };
    let answered = times.len();
    let seconds: f64 = times.iter().map(Duration::as_secs_f64).sum();
    format!(
        "{sent} sent, {answered} answered: least {:.3} s, mean {:.3} s, greatest {:.3} s",
        least.as_secs_f64(),
        seconds / answered as f64,
        greatest.as_secs_f64(),
    )
}
