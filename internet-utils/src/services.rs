// SPDX-License-Identifier: ISC

use std::time::Duration;

use tokio::io::{AsyncWrite, AsyncWriteExt};

use urf::stationd::lookup::{Lookup, Service};

const ANSWERS: Duration = Duration::from_secs(5);

type Failure = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum Away {
    #[error("cannot find {service}")]
    NotFound { service: Service, source: urf::stationd::Error },
    #[error("{service} does not answer")]
    NoAnswer { service: Service, source: Failure },
    #[error("{service} has not answered in {} s", ANSWERS.as_secs())]
    Silent { service: Service },
}

pub async fn userd(lookup: &Lookup) -> Result<userd_client::Client, Away> {
    let service = Service::Userd;
    let address = found(lookup, service).await?;
    let users = userd_client::Client::at(&address);
    answered(service, async { Ok(users.answers().await?) }).await?;
    Ok(users)
}

pub async fn messagesd(lookup: &Lookup) -> Result<messagesd_client::Client, Away> {
    let service = Service::Messagesd;
    let address = found(lookup, service).await?;
    let messagesd = messagesd_client::Client::at(&address);
    answered(service, async { Ok(messagesd.answers().await?) }).await?;
    Ok(messagesd)
}

async fn found(lookup: &Lookup, service: Service) -> Result<urf::dial::Address, Away> {
    lookup.find(service).await.map_err(|source| Away::NotFound { service, source })
}

async fn answered(
    service: Service,
    answer: impl Future<Output = Result<(), Failure>>,
) -> Result<(), Away> {
    match tokio::time::timeout(ANSWERS, answer).await {
        Ok(answered) => answered.map_err(|source| Away::NoAnswer { service, source }),
        Err(_) => Err(Away::Silent { service }),
    }
}

pub async fn turn_away<S>(mut client: S, reply: &str) -> std::io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    client.write_all(format!("{reply}\r\n").as_bytes()).await?;
    client.shutdown().await
}

#[cfg(test)]
mod tests;
