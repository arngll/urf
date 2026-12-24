// SPDX-License-Identifier: ISC

use urf::config::{ConfigError, ForwardRemoteConfig, MailConfig};
use urf::types::station;
use urf::wire::station::Client;

const STATION: &str = "URF_STATION";
const PACKETD_CLIENT: &str = "URF_PACKETD_CLIENT";
const STANZA: &str = "URF_STANZA";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("usage: rfmsgsfwd PARTNER")]
    Usage,
    #[error("{0} is not set")]
    Missing(&'static str),
    #[error("{name} is {text:?}: {why}")]
    Station { name: &'static str, text: String, why: station::Error },
    #[error("{PACKETD_CLIENT} is not a client's descriptor in hexadecimal")]
    Client,
    #[error("{STANZA} is not KDL: {0}")]
    NotKdl(#[from] urf::kdl::Error),
    #[error("{STANZA}: {0}")]
    Stanza(#[from] ConfigError),
    #[error("{STANZA} does not describe {0}")]
    NotDescribed(station::Id),
}

#[derive(Debug, PartialEq)]
pub struct Given {
    pub station: station::Id,
    pub client: Option<Client>,
    pub partner: ForwardRemoteConfig,
}

fn parsed(name: &'static str, text: String) -> Result<station::Id, Error> {
    station::Id::parse(&text).map_err(|why| Error::Station { name, text, why })
}

fn client(text: &str) -> Result<Client, Error> {
    let descriptor = hex::decode(text).map_err(|_| Error::Client)?;
    Client::new(descriptor.into()).ok_or(Error::Client)
}

impl Given {
    pub fn read(
        mut arguments: impl Iterator<Item = String>,
        variable: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, Error> {
        let (Some(partner), None) = (arguments.next(), arguments.next()) else {
            return Err(Error::Usage);
        };
        let partner = parsed("PARTNER", partner)?;
        let given = |name| variable(name).ok_or(Error::Missing(name));
        let station = parsed(STATION, given(STATION)?)?;
        let client = variable(PACKETD_CLIENT).map(|text| client(&text)).transpose()?;
        let stanza = urf::service::stanza("rfmsgsfwd", &given(STANZA)?)?;
        let partner = MailConfig::parse(&stanza)?
            .forward_remotes
            .into_iter()
            .find(|described| described.id == partner)
            .ok_or(Error::NotDescribed(partner))?;
        Ok(Self { station, client, partner })
    }
}
