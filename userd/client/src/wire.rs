// SPDX-License-Identifier: ISC

use bstr::BString;
use jiff::Timestamp;
use urf::packet::wire::{Malformed, moment, optional_moment};
use urf::station;
use urf::time;
use urf_mail::{ha, message};
use user_api::v1;

use crate::auth::{Challenge, Code, Flags, Keyed, Login, Proven, Refused, Role, Roles, Token};
use crate::profile::{Change, Known, Profile, Query, Said, Source};
use crate::wp::{Record, Type, UpdateInfo};

pub(crate) use urf::packet::wire::read_count;
pub use urf::packet::wire::{count, read_callsign};

#[cfg(test)]
mod tests;

fn read_u16(field: &str, n: u32) -> Result<u16, Malformed> {
    u16::try_from(n).map_err(|_| Malformed::new(field, format!("{n} is more than {}", u16::MAX)))
}

fn at(at: Option<&message::At>) -> Vec<u8> {
    at.map(|at| at.to_vec()).unwrap_or_default()
}

fn read_home(text: &[u8]) -> Result<Option<message::At>, Malformed> {
    if text.is_empty() { Ok(None) } else { message::At::from_wire("homebbs", text).map(Some) }
}

fn read_hier(text: Vec<u8>) -> Result<ha::Bbs, Malformed> {
    ha::Bbs::from_wire("hier", text)
}

fn read_new_hier(text: Vec<u8>) -> Result<Option<ha::Bbs>, Malformed> {
    if text.is_empty() { Ok(None) } else { read_hier(text).map(Some) }
}

pub(crate) fn role(role: Role) -> v1::Role {
    match role {
        Role::Sysop => v1::Role::Sysop,
        Role::TrafficHandler => v1::Role::TrafficHandler,
    }
}

pub fn read_role(role: v1::Role) -> Result<Role, Malformed> {
    match role {
        v1::Role::Unspecified => Err(Malformed::absent("role")),
        v1::Role::Sysop => Ok(Role::Sysop),
        v1::Role::TrafficHandler => Ok(Role::TrafficHandler),
    }
}

pub fn roles(held: Roles) -> Vec<i32> {
    held.iter().map(|held| role(held).into()).collect()
}

pub(crate) fn read_roles(roles: &[i32]) -> Result<Roles, Malformed> {
    roles.iter().map(|&n| read_role(v1::Role::try_from(n).unwrap_or_default())).collect()
}

pub fn flags(flags: Flags) -> Vec<i32> {
    let named = [(Flags::KEY_ONLY, v1::Flag::KeyOnly), (Flags::DISABLED, v1::Flag::Disabled)];
    named
        .into_iter()
        .filter(|(flag, _)| flags.contains(*flag))
        .map(|(_, named)| named.into())
        .collect()
}

pub fn read_flags(flags: &[i32]) -> Result<Flags, Malformed> {
    flags
        .iter()
        .enumerate()
        .map(|(at, &n)| match v1::Flag::try_from(n) {
            Ok(v1::Flag::KeyOnly) => Ok(Flags::KEY_ONLY),
            Ok(v1::Flag::Disabled) => Ok(Flags::DISABLED),
            Ok(v1::Flag::Unspecified) | Err(_) => {
                Err(Malformed::new(&format!("flags[{at}]"), format!("{n} names no flag")))
            }
        })
        .collect()
}

pub(crate) fn read_login(reply: v1::LogInReply) -> Result<Result<Login, Refused>, Malformed> {
    use v1::log_in_reply::Answer;
    match reply.answer.ok_or_else(|| Malformed::absent("answer"))? {
        Answer::LoggedIn(v1::LoggedIn { callsign: _, roles }) => {
            Ok(Ok(Login { roles: read_roles(&roles)? }))
        }
        Answer::Refused(refusal) => match v1::LogInRefusal::try_from(refusal) {
            Ok(v1::LogInRefusal::WrongPassword) => Ok(Err(Refused::WrongPassword)),
            Ok(v1::LogInRefusal::Disabled) => Ok(Err(Refused::Disabled)),
            Ok(v1::LogInRefusal::Unspecified) | Err(_) => {
                Err(Malformed::new("refused", format!("{refusal} names no refusal")))
            }
        },
    }
}

pub fn challenge(challenge: Challenge) -> v1::Challenge {
    let Challenge { salt, b_pub, token: Token(token) } = challenge;
    v1::Challenge { salt, public_ephemeral: b_pub, token }
}

pub(crate) fn read_challenge(challenge: v1::Challenge) -> Challenge {
    let v1::Challenge { salt, public_ephemeral, token } = challenge;
    Challenge { salt, b_pub: public_ephemeral, token: Token(token) }
}

pub(crate) fn proof(Token(token): Token, a_pub: &[u8], m1: &[u8]) -> v1::ProveRequest {
    v1::ProveRequest {
        token,
        public_ephemeral: a_pub.to_vec(),
        proof: m1.to_vec(),
        session_key: false,
    }
}

pub(crate) fn read_proven(proven: v1::Proven) -> Result<Proven, Malformed> {
    let roles = read_roles(&proven.roles)?;
    Ok(Proven { server_proof: proven.server_proof, roles })
}

pub(crate) fn read_keyed(proven: v1::Proven) -> Result<Keyed, Malformed> {
    let session_key = proven.session_key.ok_or_else(|| Malformed::absent("session_key"))?;
    Ok(Keyed { server_proof: proven.server_proof, session_key })
}

pub fn read_code(text: &str) -> Result<Code, Malformed> {
    text.parse().map_err(|_| Malformed::new("code", format!("{text:?} is not six digits")))
}

pub(crate) fn read_accepted(accepted: &v1::Accepted) -> Result<Login, Malformed> {
    Ok(Login { roles: read_roles(&accepted.roles)? })
}

pub fn profile(profile: &Profile) -> v1::Profile {
    v1::Profile {
        callsign: profile.call.to_string(),
        name: profile.name.to_vec(),
        homebbs: at(profile.homebbs.as_ref()),
        qth: profile.qth.to_vec(),
        zip: profile.zip.to_vec(),
        expert: profile.expert,
        page_length: profile.page_len.into(),
        last_connected: profile.last_connected.map(time::wire_timestamp),
        created: Some(time::wire_timestamp(profile.created)),
        connects: profile.connects_in,
        hier: profile.hier.as_ref().map(|address| address.to_vec()),
    }
}

pub(crate) fn read_profile(profile: v1::Profile) -> Result<Profile, Malformed> {
    Ok(Profile {
        call: read_callsign("callsign", &profile.callsign)?,
        name: profile.name.into(),
        homebbs: read_home(&profile.homebbs)?,
        hier: profile.hier.map(read_hier).transpose()?,
        qth: profile.qth.into(),
        zip: profile.zip.into(),
        expert: profile.expert,
        page_len: read_u16("page_length", profile.page_length)?,
        last_connected: optional_moment("last_connected", profile.last_connected)?,
        created: moment("created", profile.created)?,
        connects_in: profile.connects,
    })
}

pub(crate) fn change(operator: &station::Callsign, change: &Change) -> v1::ChangeProfileRequest {
    v1::ChangeProfileRequest {
        callsign: operator.to_string(),
        name: change.name.clone().map(Vec::from),
        homebbs: change.homebbs.as_ref().map(|home| at(home.as_ref())),
        qth: change.qth.clone().map(Vec::from),
        zip: change.zip.clone().map(Vec::from),
        page_length: change.page_len.map(u32::from),
        expert: change.expert,
        hier: change.hier.as_ref().map(|address| address.as_deref().unwrap_or_default().to_vec()),
    }
}

pub fn read_change(request: v1::ChangeProfileRequest) -> Result<Change, Malformed> {
    Ok(Change {
        name: request.name.map(BString::from),
        homebbs: request.homebbs.map(|text| read_home(&text)).transpose()?,
        hier: request.hier.map(read_new_hier).transpose()?,
        qth: request.qth.map(BString::from),
        zip: request.zip.map(BString::from),
        page_len: request.page_length.map(|n| read_u16("page_length", n)).transpose()?,
        expert: request.expert,
    })
}

pub(crate) fn query(query: &Query) -> v1::known_by_request::Query {
    use v1::known_by_request::Query as Asked;
    match query {
        Query::HomeBbs(at) => Asked::Homebbs(at.to_vec()),
        Query::Area(area) => Asked::Area(area.to_vec()),
        Query::Zip(zip) => Asked::Zip(zip.to_vec()),
    }
}

pub fn read_query(query: Option<v1::known_by_request::Query>) -> Result<Query, Malformed> {
    use v1::known_by_request::Query as Asked;
    match query.ok_or_else(|| Malformed::absent("query"))? {
        Asked::Homebbs(at) => message::At::from_wire("homebbs", &at).map(Query::HomeBbs),
        Asked::Area(area) => Ok(Query::Area(area.into())),
        Asked::Zip(zip) => Ok(Query::Zip(zip.into())),
    }
}

fn said<T: AsRef<[u8]>>(said: &Said<T>) -> v1::Said {
    let source = match said.source {
        Source::Profile => v1::Source::Profile,
        Source::WhitePages => v1::Source::WhitePages,
    };
    v1::Said { value: said.value.as_ref().to_vec(), source: source.into() }
}

fn read_said(field: &str, said: Option<v1::Said>) -> Result<Option<Said<BString>>, Malformed> {
    let Some(said) = said else { return Ok(None) };
    let source = match said.source() {
        v1::Source::Unspecified => return Err(Malformed::absent("source").within(field)),
        v1::Source::Profile => Source::Profile,
        v1::Source::WhitePages => Source::WhitePages,
    };
    Ok(Some(Said { value: said.value.into(), source }))
}

pub fn known(known: &Known) -> v1::Known {
    let homebbs = known
        .homebbs
        .as_ref()
        .map(|home| Said { value: home.value.as_bstr(), source: home.source });
    v1::Known {
        callsign: known.call.to_string(),
        name: known.name.as_ref().map(said),
        homebbs: homebbs.as_ref().map(said),
        qth: known.qth.as_ref().map(said),
        zip: known.zip.as_ref().map(said),
        hier: known.hier.as_ref().map(|address| address.to_vec()),
    }
}

pub(crate) fn read_known(known: v1::Known) -> Result<Known, Malformed> {
    let homebbs = match read_said("homebbs", known.homebbs)? {
        Some(Said { value, source }) => {
            Some(Said { value: message::At::from_wire("homebbs", &value)?, source })
        }
        None => None,
    };
    Ok(Known {
        call: read_callsign("callsign", &known.callsign)?,
        name: read_said("name", known.name)?,
        homebbs,
        hier: known.hier.map(read_hier).transpose()?,
        qth: read_said("qth", known.qth)?,
        zip: read_said("zip", known.zip)?,
    })
}

fn authority(authority: Type) -> v1::Authority {
    match authority {
        Type::Guessed => v1::Authority::Guessed,
        Type::Inferred => v1::Authority::Inferred,
        Type::User => v1::Authority::User,
    }
}

pub fn read_authority(authority: v1::Authority) -> Result<Type, Malformed> {
    match authority {
        v1::Authority::Unspecified => Err(Malformed::absent("authority")),
        v1::Authority::Guessed => Ok(Type::Guessed),
        v1::Authority::Inferred => Ok(Type::Inferred),
        v1::Authority::User => Ok(Type::User),
    }
}

pub(crate) fn update(
    call: &station::Callsign,
    by: Type,
    info: &UpdateInfo,
    at: Timestamp,
) -> v1::UpdateRequest {
    v1::UpdateRequest {
        callsign: call.to_string(),
        authority: authority(by).into(),
        at: Some(time::wire_timestamp(at)),
        name: info.name.clone().map(Vec::from),
        homebbs: info.homebbs.as_ref().map(|at| at.to_vec()),
        qth: info.qth.clone().map(Vec::from),
        zip: info.zip.clone().map(Vec::from),
    }
}

pub fn read_update(request: v1::UpdateRequest) -> Result<UpdateInfo, Malformed> {
    Ok(UpdateInfo {
        name: request.name.map(BString::from),
        homebbs: request
            .homebbs
            .map(|text| message::At::from_wire("homebbs", &text))
            .transpose()?,
        qth: request.qth.map(BString::from),
        zip: request.zip.map(BString::from),
    })
}

pub fn record(record: &Record) -> v1::Record {
    v1::Record {
        callsign: record.callsign.to_string(),
        name: record.name.to_vec(),
        authority: authority(record.wp_type).into(),
        changed: record.changed,
        seen: record.seen_count.into(),
        last_modified: record.last_modified.map(time::wire_timestamp),
        last_seen: record.last_seen.map(time::wire_timestamp),
        stated: Some(v1::Whereabouts {
            homebbs: at(record.first_homebbs.as_ref()),
            qth: record.first_qth.to_vec(),
            zip: record.first_zip.to_vec(),
        }),
        heard: Some(v1::Whereabouts {
            homebbs: at(record.second_homebbs.as_ref()),
            qth: record.second_qth.to_vec(),
            zip: record.second_zip.to_vec(),
        }),
    }
}

pub fn read_record(record: v1::Record) -> Result<Record, Malformed> {
    let wp_type = read_authority(record.authority())?;
    let stated = record.stated.unwrap_or_default();
    let heard = record.heard.unwrap_or_default();
    Ok(Record {
        callsign: read_callsign("callsign", &record.callsign)?,
        name: record.name.into(),
        wp_type,
        changed: record.changed,
        seen_count: read_u16("seen", record.seen)?,
        last_modified: optional_moment("last_modified", record.last_modified)?,
        last_seen: optional_moment("last_seen", record.last_seen)?,
        first_homebbs: read_home(&stated.homebbs).map_err(|e| e.within("stated"))?,
        second_homebbs: read_home(&heard.homebbs).map_err(|e| e.within("heard"))?,
        first_zip: stated.zip.into(),
        second_zip: heard.zip.into(),
        first_qth: stated.qth.into(),
        second_qth: heard.qth.into(),
    })
}
