// SPDX-License-Identifier: ISC

use std::time::Duration;

use tokio::io::{AsyncWrite, AsyncWriteExt};

use urf::stationd::lookup::{Lookup, Service};
use urf::store::StoreError;

const ANSWERS: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum Away {
    #[error("cannot find {service}")]
    NotFound { service: Service, source: urf::stationd::Error },
    #[error("cannot call {service}")]
    NotCalled { service: Service, source: StoreError },
    #[error("{service} does not answer")]
    NoAnswer { service: Service, source: StoreError },
    #[error("{service} has not answered in {} s", ANSWERS.as_secs())]
    Silent { service: Service },
}

pub async fn userd(lookup: &Lookup) -> Result<userd_client::Client, Away> {
    let service = Service::Userd;
    let address = found(lookup, service).await?;
    let users =
        userd_client::Client::at(&address).map_err(|source| Away::NotCalled { service, source })?;
    answered(service, users.answers()).await?;
    Ok(users)
}

pub async fn messagesd(lookup: &Lookup) -> Result<messagesd_client::Client, Away> {
    let service = Service::Messagesd;
    let address = found(lookup, service).await?;
    let messagesd = messagesd_client::Client::at(&address)
        .map_err(|source| Away::NotCalled { service, source })?;
    answered(service, messagesd.answers()).await?;
    Ok(messagesd)
}

async fn found(lookup: &Lookup, service: Service) -> Result<urf::dial::Address, Away> {
    lookup.find(service).await.map_err(|source| Away::NotFound { service, source })
}

async fn answered(
    service: Service,
    answer: impl Future<Output = Result<(), StoreError>>,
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
