// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use urf::calls;
use urf::packet::wire::{Malformed, moment};
use urf::station;
use urf::store::StoreError;
use urf::time;
use urf::types::message;
use urf::types::user::{Change, Known, Profile, Query, Said, Source};
use urf::types::wp::{Record, Type, UpdateInfo};
use user_api::v1;

use crate::auth::{Challenge, Flags, Keyed, Login, Proven, Refused, Role, Token};

#[cfg(test)]
mod tests;

pub(crate) fn failed(error: &calls::Error) -> StoreError {
    StoreError::Userd(error.to_string())
}

pub(crate) fn unreadable(malformed: &Malformed) -> StoreError {
    StoreError::Userd(format!("the reply is malformed: {malformed}"))
}

pub fn timestamp(at: Timestamp) -> prost_types::Timestamp {
    time::wire_timestamp(at)
}

fn read_moment(
    field: &str,
    at: Option<prost_types::Timestamp>,
) -> Result<Option<Timestamp>, Malformed> {
    at.map(|at| moment(field, Some(at))).transpose()
}

pub fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

pub(crate) fn read_count(field: &str, n: u64) -> Result<usize, Malformed> {
    usize::try_from(n).map_err(|why| Malformed::new(field, why))
}

fn read_u16(field: &str, n: u32) -> Result<u16, Malformed> {
    u16::try_from(n).map_err(|_| Malformed::new(field, format!("{n} is more than {}", u16::MAX)))
}

pub fn read_callsign(field: &str, text: &str) -> Result<station::Callsign, Malformed> {
    station::Callsign::new(text)
        .map_err(|_| Malformed::new(field, format!("{text:?} is not a callsign")))
}

fn at(at: Option<&message::At>) -> String {
    at.map(ToString::to_string).unwrap_or_default()
}

fn read_at(field: &str, text: &str) -> Result<message::At, Malformed> {
    message::At::new(text).ok_or_else(|| Malformed::new(field, format!("{text:?} is not a BBS")))
}

fn read_home(text: &str) -> Result<Option<message::At>, Malformed> {
    if text.is_empty() { Ok(None) } else { read_at("homebbs", text).map(Some) }
}

pub(crate) fn role(role: Role) -> v1::Role {
    match role {
        Role::Sysop => v1::Role::Sysop,
    }
}

pub fn read_role(role: v1::Role) -> Result<Role, Malformed> {
    match role {
        v1::Role::Unspecified => Err(Malformed::absent("role")),
        v1::Role::Sysop => Ok(Role::Sysop),
    }
}

pub fn roles(held: impl IntoIterator<Item = Role>) -> Vec<i32> {
    held.into_iter().map(|held| role(held).into()).collect()
}

pub(crate) fn read_roles(roles: &[i32]) -> Result<Vec<Role>, Malformed> {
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
            Ok(Ok(Login { sysop: read_roles(&roles)?.contains(&Role::Sysop) }))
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
    let sysop = read_roles(&proven.roles)?.contains(&Role::Sysop);
    Ok(Proven { server_proof: proven.server_proof, sysop })
}

pub(crate) fn read_keyed(proven: v1::Proven) -> Result<Keyed, Malformed> {
    let session_key = proven.session_key.ok_or_else(|| Malformed::absent("session_key"))?;
    Ok(Keyed { server_proof: proven.server_proof, session_key })
}

pub fn profile(profile: &Profile) -> v1::Profile {
    v1::Profile {
        callsign: profile.call.to_string(),
        name: profile.name.clone(),
        homebbs: at(profile.homebbs.as_ref()),
        qth: profile.qth.clone(),
        zip: profile.zip.clone(),
        expert: profile.expert,
        page_length: profile.page_len.into(),
        last_connected: profile.last_connected.map(timestamp),
        created: Some(timestamp(profile.created)),
        connects: profile.connects_in,
    }
}

pub(crate) fn read_profile(profile: v1::Profile) -> Result<Profile, Malformed> {
    Ok(Profile {
        call: read_callsign("callsign", &profile.callsign)?,
        name: profile.name,
        homebbs: read_home(&profile.homebbs)?,
        qth: profile.qth,
        zip: profile.zip,
        expert: profile.expert,
        page_len: read_u16("page_length", profile.page_length)?,
        last_connected: read_moment("last_connected", profile.last_connected)?,
        created: moment("created", profile.created)?,
        connects_in: profile.connects,
    })
}

pub(crate) fn change(operator: &station::Callsign, change: &Change) -> v1::ChangeProfileRequest {
    v1::ChangeProfileRequest {
        callsign: operator.to_string(),
        name: change.name.clone(),
        homebbs: change.homebbs.as_ref().map(|home| at(home.as_ref())),
        qth: change.qth.clone(),
        zip: change.zip.clone(),
        page_length: change.page_len.map(u32::from),
        expert: change.expert,
    }
}

pub fn read_change(request: v1::ChangeProfileRequest) -> Result<Change, Malformed> {
    Ok(Change {
        name: request.name,
        homebbs: request.homebbs.map(|text| read_home(&text)).transpose()?,
        qth: request.qth,
        zip: request.zip,
        page_len: request.page_length.map(|n| read_u16("page_length", n)).transpose()?,
        expert: request.expert,
    })
}

pub(crate) fn query(query: &Query) -> v1::known_by_request::Query {
    use v1::known_by_request::Query as Asked;
    match query {
        Query::HomeBbs(at) => Asked::Homebbs(at.to_string()),
        Query::Area(area) => Asked::Area(area.clone()),
        Query::Zip(zip) => Asked::Zip(zip.clone()),
    }
}

pub fn read_query(query: Option<v1::known_by_request::Query>) -> Result<Query, Malformed> {
    use v1::known_by_request::Query as Asked;
    match query.ok_or_else(|| Malformed::absent("query"))? {
        Asked::Homebbs(at) => read_at("homebbs", &at).map(Query::HomeBbs),
        Asked::Area(area) => Ok(Query::Area(area)),
        Asked::Zip(zip) => Ok(Query::Zip(zip)),
    }
}

fn said(said: &Said<String>) -> v1::Said {
    let source = match said.source {
        Source::Profile => v1::Source::Profile,
        Source::WhitePages => v1::Source::WhitePages,
    };
    v1::Said { value: said.value.clone(), source: source.into() }
}

fn read_said(field: &str, said: Option<v1::Said>) -> Result<Option<Said<String>>, Malformed> {
    let Some(said) = said else { return Ok(None) };
    let source = match said.source() {
        v1::Source::Unspecified => return Err(Malformed::absent("source").within(field)),
        v1::Source::Profile => Source::Profile,
        v1::Source::WhitePages => Source::WhitePages,
    };
    Ok(Some(Said { value: said.value, source }))
}

pub fn known(known: &Known) -> v1::Known {
    let homebbs = known
        .homebbs
        .as_ref()
        .map(|home| Said { value: home.value.to_string(), source: home.source });
    v1::Known {
        callsign: known.call.to_string(),
        name: known.name.as_ref().map(said),
        homebbs: homebbs.as_ref().map(said),
        qth: known.qth.as_ref().map(said),
        zip: known.zip.as_ref().map(said),
    }
}

pub(crate) fn read_known(known: v1::Known) -> Result<Known, Malformed> {
    let homebbs = match read_said("homebbs", known.homebbs)? {
        Some(Said { value, source }) => Some(Said { value: read_at("homebbs", &value)?, source }),
        None => None,
    };
    Ok(Known {
        call: read_callsign("callsign", &known.callsign)?,
        name: read_said("name", known.name)?,
        homebbs,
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
        at: Some(timestamp(at)),
        name: info.name.clone(),
        homebbs: info.homebbs.as_ref().map(ToString::to_string),
        qth: info.qth.clone(),
        zip: info.zip.clone(),
    }
}

pub fn read_update(request: v1::UpdateRequest) -> Result<UpdateInfo, Malformed> {
    Ok(UpdateInfo {
        name: request.name,
        homebbs: request.homebbs.map(|text| read_at("homebbs", &text)).transpose()?,
        qth: request.qth,
        zip: request.zip,
    })
}

pub fn record(record: &Record) -> v1::Record {
    v1::Record {
        callsign: record.callsign.to_string(),
        name: record.name.clone(),
        authority: authority(record.wp_type).into(),
        changed: record.changed,
        seen: record.seen_count.into(),
        last_modified: record.last_modified.map(timestamp),
        last_seen: record.last_seen.map(timestamp),
        stated: Some(v1::Whereabouts {
            homebbs: at(record.first_homebbs.as_ref()),
            qth: record.first_qth.clone(),
            zip: record.first_zip.clone(),
        }),
        heard: Some(v1::Whereabouts {
            homebbs: at(record.second_homebbs.as_ref()),
            qth: record.second_qth.clone(),
            zip: record.second_zip.clone(),
        }),
    }
}

pub(crate) fn read_record(record: v1::Record) -> Result<Record, Malformed> {
    let wp_type = read_authority(record.authority())?;
    let stated = record.stated.unwrap_or_default();
    let heard = record.heard.unwrap_or_default();
    Ok(Record {
        callsign: read_callsign("callsign", &record.callsign)?,
        name: record.name,
        wp_type,
        changed: record.changed,
        seen_count: read_u16("seen", record.seen)?,
        last_modified: read_moment("last_modified", record.last_modified)?,
        last_seen: read_moment("last_seen", record.last_seen)?,
        first_homebbs: read_home(&stated.homebbs).map_err(|e| e.within("stated"))?,
        second_homebbs: read_home(&heard.homebbs).map_err(|e| e.within("heard"))?,
        first_zip: stated.zip,
        second_zip: heard.zip,
        first_qth: stated.qth,
        second_qth: heard.qth,
    })
}
