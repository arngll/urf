// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use messagesd_client::Refusal;
use messagesd_client::message::{AreaCounts, AreaListing, Reference, Requester, Scope};
use rusqlite::{OptionalExtension, Transaction, params, params_from_iter};
use urf::station;
use urf_mail::message::{self, Area, MadeArea};
use urf_store::actor::Reader;
use urf_store::error::StoreError;
use urf_store::{Octets, column_usize};

use super::{
    Handle, Marking, add_place, area, do_get_header, do_mark, do_places, entries, number, readable,
};
use crate::store::Error;
use crate::store::message::permission;
use crate::store::message::selection::{self, Param};

impl Handle {
    pub fn make_area(&self, made: &MadeArea, requester: Requester) -> Result<(), Error> {
        let made = made.clone();
        self.db.write(move |tx| {
            permission::user_of(&requester, made.as_ref())?;
            if is_made(&Reader::of(tx), made.as_ref())? {
                return Err(Refusal::AreaExists(made.into()).into());
            }
            for area in made.with_those_above() {
                add_made(tx, &area)?;
            }
            Ok(())
        })
    }

    pub fn remove_area(&self, made: &MadeArea, requester: Requester) -> Result<(), Error> {
        let made = made.clone();
        self.db.write(move |tx| {
            permission::user_of(&requester, made.as_ref())?;
            if !is_made(&Reader::of(tx), made.as_ref())? {
                return Err(Refusal::NoSuchArea(made.into()).into());
            }
            if !is_empty(&Reader::of(tx), made.as_ref())? {
                return Err(Refusal::AreaNotEmpty(made.into()).into());
            }
            Ok(delete_made(tx, &made)?)
        })
    }

    pub fn made_areas(
        &self,
        user: &station::Callsign,
        requester: Requester,
    ) -> Result<Vec<AreaCounts>, StoreError> {
        if permission::user_of(&requester, &Area::of_user(user)).is_err() {
            return Ok(Vec::new());
        }
        let user = *user;
        self.db.read(move |conn| do_made_areas(conn, &user, &requester))
    }

    pub fn list_area(
        &self,
        area: &Area,
        requester: Requester,
        now: Timestamp,
    ) -> Result<AreaListing, StoreError> {
        let area = area.clone();
        let scope = Scope { requester, killed: false };
        let query = selection::select(&message::Selection::Area(area.clone()), &scope, now);
        self.db.read(move |conn| {
            conn.snapshot(|conn| {
                Ok(AreaListing {
                    next_number: number_given_next(conn, &area)?,
                    entries: entries(conn, &query.sql, params_from_iter(query.params))?,
                })
            })
        })
    }

    pub fn file(
        &self,
        names: &[message::Name],
        into: &Area,
        requester: Requester,
    ) -> Result<Vec<message::Name>, Error> {
        let (names, into) = (names.to_vec(), into.clone());
        self.db.write(move |tx| {
            let user = permission::user_of(&requester, &into)?;
            names.iter().map(|name| do_file(tx, name, &into, &user, &requester)).collect()
        })
    }

    pub fn move_to(
        &self,
        names: &[message::Name],
        into: &Area,
        requester: Requester,
    ) -> Result<Vec<message::Name>, Error> {
        let (names, into) = (names.to_vec(), into.clone());
        self.db.write(move |tx| {
            let user = permission::user_of(&requester, &into)?;
            names.iter().map(|name| do_move(tx, name, &into, &user, &requester)).collect()
        })
    }

    pub fn unfile(&self, names: &[message::Name], requester: Requester) -> Result<(), Error> {
        let names = names.to_vec();
        self.db.write(move |tx| {
            for name in &names {
                do_unfile(tx, name, &requester)?;
            }
            Ok(())
        })
    }

    pub fn discard(
        &self,
        area: &Area,
        ids: &[message::Id],
        requester: Requester,
    ) -> Result<(), Error> {
        let (area, ids) = (area.clone(), ids.to_vec());
        self.db.write(move |tx| {
            for &id in &ids {
                do_discard(tx, &area, id, &requester)?;
            }
            Ok(())
        })
    }
}

fn add_made(tx: &Transaction<'_>, made: &MadeArea) -> Result<(), StoreError> {
    tx.prepare_cached("INSERT OR IGNORE INTO made_areas (name) VALUES (?1)")?
        .execute(params![Octets(made.as_ref().path())])?;
    Ok(())
}

fn delete_made(tx: &Transaction<'_>, made: &MadeArea) -> Result<(), StoreError> {
    tx.prepare_cached("DELETE FROM made_areas WHERE name = ?1")?
        .execute(params![Octets(made.as_ref().path())])?;
    Ok(())
}

fn is_made(conn: &Reader<'_>, area: &Area) -> Result<bool, StoreError> {
    let mut stmt = conn.prepare_cached("SELECT 1 FROM made_areas WHERE name = ?1")?;
    Ok(stmt.exists(params![Octets(area.path())])?)
}

fn is_empty(conn: &Reader<'_>, area: &Area) -> Result<bool, StoreError> {
    let holds_something = conn
        .prepare_cached(
            "SELECT 1 FROM places JOIN message_headers ON id = msg_id \
             WHERE area = ?1 AND killed = 0 \
             UNION ALL SELECT 1 FROM made_areas \
             WHERE substr(name, 1, length(?1) + 1) = ?1 || '/'",
        )?
        .exists(params![Octets(area.path())])?;
    Ok(!holds_something)
}

fn do_made_areas(
    conn: &Reader<'_>,
    user: &station::Callsign,
    requester: &Requester,
) -> Result<Vec<AreaCounts>, StoreError> {
    let shown = selection::shown_to(requester);
    let sql = format!(
        "SELECT made_areas.name, COUNT(id), COUNT(id) - COUNT(sequences.msg_id) \
         FROM made_areas \
         LEFT JOIN places ON places.area = made_areas.name \
         LEFT JOIN message_headers ON id = places.msg_id AND {} \
         LEFT JOIN sequences ON operator = ? AND sequences.area = made_areas.name \
         AND sequences.name = ? AND sequences.msg_id = id \
         WHERE made_areas.name LIKE ? || '/%' \
         GROUP BY made_areas.name ORDER BY made_areas.name",
        shown.sql
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let path = Param::text(Area::of_user(user).path());
    let params = [shown.params, selection::seen_by(requester.callsign()), vec![path]].concat();
    let rows = stmt.query_map(params_from_iter(params), |row| {
        Ok(AreaCounts {
            area: area(row, 0)?,
            count: column_usize(row.get(1)?)?,
            new: column_usize(row.get(2)?)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn number_given_next(conn: &Reader<'_>, area: &Area) -> Result<message::Number, StoreError> {
    let next = conn
        .prepare_cached("SELECT next_number FROM areas WHERE name = ?1")?
        .query_row(params![Octets(area.path())], |row| row.get(0).and_then(number))
        .optional()?;
    Ok(next.unwrap_or(message::Number::FIRST))
}

fn number_in(
    conn: &Reader<'_>,
    area: &Area,
    id: message::Id,
) -> Result<Option<message::Number>, StoreError> {
    let found = conn
        .prepare_cached("SELECT number FROM places WHERE area = ?1 AND msg_id = ?2")?
        .query_row(params![Octets(area.path()), id.0], |row| row.get(0).and_then(number))
        .optional()?;
    Ok(found)
}

fn live(
    conn: &Reader<'_>,
    name: &message::Name,
    requester: &Requester,
) -> Result<message::Header, Error> {
    let header = readable(conn, &Reference::Name(name.clone()), requester)?;
    if header.killed {
        return Err(Refusal::NoneAt(name.clone()).into());
    }
    permission::may_file(requester, &header)?;
    Ok(header)
}

pub(in crate::store::message) fn place_by_header(
    tx: &Transaction<'_>,
    header: &message::Header,
) -> Result<(), StoreError> {
    let areas = message::areas_of(&header.from, &header.dst);
    for place in do_places(&Reader::of(tx), header.id)? {
        if !areas.contains(&place.area) {
            leave(tx, &place.area, header.id)?;
        }
    }
    for area in &areas {
        if number_in(&Reader::of(tx), area, header.id)?.is_none() {
            add_place(tx, area, header.id)?;
        }
    }
    Ok(())
}

fn check_belongs(conn: &Reader<'_>, header: &message::Header, into: &Area) -> Result<(), Error> {
    if message::areas_of(&header.from, &header.dst).contains(into) || is_made(conn, into)? {
        return Ok(());
    }
    Err(match MadeArea::try_from(into.clone()) {
        Ok(made) => Refusal::NoSuchArea(made.into()),
        Err(message::NotMakeable(area)) => Refusal::NotFiledIn(area),
    }
    .into())
}

fn do_file(
    tx: &Transaction<'_>,
    name: &message::Name,
    into: &Area,
    user: &station::Callsign,
    requester: &Requester,
) -> Result<message::Name, Error> {
    let header = live(&Reader::of(tx), name, requester)?;
    permission::may_file(&Requester::User(*user), &header)?;
    check_belongs(&Reader::of(tx), &header, into)?;
    if let Some(number) = number_in(&Reader::of(tx), into, header.id)? {
        return Ok(message::Name { area: into.clone(), number });
    }
    let number = add_place(tx, into, header.id)?;
    copy_marks(tx, user, &name.area, into, header.id)?;
    Ok(message::Name { area: into.clone(), number })
}

fn copy_marks(
    tx: &Transaction<'_>,
    user: &station::Callsign,
    from: &Area,
    into: &Area,
    id: message::Id,
) -> Result<(), StoreError> {
    tx.prepare_cached(
        "INSERT INTO sequences (operator, name, area, msg_id) \
         SELECT operator, name, ?1, msg_id FROM sequences \
         WHERE operator = ?2 AND area = ?3 AND msg_id = ?4",
    )?
    .execute(params![Octets(into.path()), user.as_str(), Octets(from.path()), id.0])?;
    Ok(())
}

fn do_move(
    tx: &Transaction<'_>,
    name: &message::Name,
    into: &Area,
    user: &station::Callsign,
    requester: &Requester,
) -> Result<message::Name, Error> {
    if !name.area.is_of(user) {
        return Err(Refusal::AreaNotYours(name.area.clone()).into());
    }
    let header = live(&Reader::of(tx), name, requester)?;
    let filed = do_file(tx, name, into, user, requester)?;
    if filed != *name {
        leave(tx, &name.area, header.id)?;
    }
    Ok(filed)
}

fn do_unfile(
    tx: &Transaction<'_>,
    name: &message::Name,
    requester: &Requester,
) -> Result<(), Error> {
    let user = permission::user_of(requester, &name.area)?;
    let header = live(&Reader::of(tx), name, requester)?;
    if !may_leave(&Reader::of(tx), &header, &name.area, &user)? {
        return Err(Refusal::LastPlace(name.clone()).into());
    }
    Ok(leave(tx, &name.area, header.id)?)
}

fn do_discard(
    tx: &Transaction<'_>,
    area: &Area,
    id: message::Id,
    requester: &Requester,
) -> Result<(), Error> {
    let Some(header) = do_get_header(&Reader::of(tx), id)? else { return Ok(()) };
    permission::may_file(requester, &header)?;
    if number_in(&Reader::of(tx), area, id)?.is_none() {
        return Ok(());
    }
    if let Ok(user) = permission::user_of(requester, area)
        && may_leave(&Reader::of(tx), &header, area, &user)?
    {
        return Ok(leave(tx, area, id)?);
    }
    permission::allow(requester, &Marking::Kill, &header)?;
    Ok(do_mark(tx, id, Marking::Kill)?)
}

fn may_leave(
    conn: &Reader<'_>,
    header: &message::Header,
    from: &Area,
    user: &station::Callsign,
) -> Result<bool, StoreError> {
    if !permission::sent_or_receives(&Requester::User(*user), header) {
        return Ok(true);
    }
    let mut stmt = conn.prepare_cached(
        "SELECT 1 FROM places WHERE msg_id = ?1 AND area <> ?2 \
         AND (area = ?3 OR area LIKE ?3 || '/%')",
    )?;
    let own = Octets(Area::of_user(user).path());
    Ok(stmt.exists(params![header.id.0, Octets(from.path()), own])?)
}

fn leave(tx: &Transaction<'_>, area: &Area, id: message::Id) -> Result<(), StoreError> {
    let area = Octets(area.path());
    tx.prepare_cached("DELETE FROM sequences WHERE area = ?1 AND msg_id = ?2")?
        .execute(params![area, id.0])?;
    tx.prepare_cached("DELETE FROM places WHERE area = ?1 AND msg_id = ?2")?
        .execute(params![area, id.0])?;
    Ok(())
}
