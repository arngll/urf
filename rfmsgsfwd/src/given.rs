// SPDX-License-Identifier: ISC

use urf::station;
use urf::stationd::variables::{STANZA, STATION};
use urf_config::{ConfigError, ForwardRemoteConfig, MailConfig};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("usage: rfmsgsfwd PARTNER")]
    Usage,
    #[error("{0} is not set")]
    Missing(&'static str),
    #[error("{name} is {text:?}: {why}")]
    Station { name: &'static str, text: String, why: station::Error },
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
    pub partner: ForwardRemoteConfig,
}

fn parsed(name: &'static str, text: String) -> Result<station::Id, Error> {
    text.parse::<station::Id>().map_err(|why| Error::Station { name, text, why })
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
        let stanza = urf::service::stanza("rfmsgsfwd", &given(STANZA)?)?;
        let partner = MailConfig::parse(&stanza)?
            .forward_remotes
            .into_iter()
            .find(|described| described.id == partner)
            .ok_or(Error::NotDescribed(partner))?;
        Ok(Self { station, partner })
    }
}
