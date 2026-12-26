// SPDX-License-Identifier: ISC

use std::slice;

use messagesd_client::message::Requester;
use urf_mail::message::{Area, Name, Selection};

use super::commands::{area_counts, area_line, each_chosen};
use super::format::{Command, refused};
use super::session::Bbs;
use crate::command::eval::Evaluated;
use crate::definitions::Diagnostic;

pub(super) async fn make_area(
    bbs: &Bbs,
    made: &Area,
    requester: Requester,
) -> Result<Evaluated, Diagnostic> {
    let said = match bbs.mail.messages.make_area(made, requester).await {
        Ok(()) => format!("Area {made} made.\n"),
        Err(why) => refused(&why, Command::MakeArea(bbs.user()))?,
    };
    Ok(Evaluated::text(said))
}

pub(super) async fn remove_area(
    bbs: &Bbs,
    here: &mut Area,
    removed: &Area,
    requester: Requester,
) -> Result<Evaluated, Diagnostic> {
    if let Err(why) = bbs.mail.messages.remove_area(removed, requester).await {
        return refused(&why, Command::RemoveArea).map(Evaluated::text);
    }
    let mut said = format!("Area {removed} removed.\n");
    if here == removed {
        *here = Area::of_user(bbs.user());
        said.push_str(&area_line(&area_counts(bbs, here, requester).await?));
    }
    Ok(Evaluated::text(said))
}

pub(super) async fn file(
    bbs: &Bbs,
    which: &Selection,
    into: &Area,
    requester: Requester,
) -> Result<Evaluated, Diagnostic> {
    each_chosen(bbs, slice::from_ref(which), requester, |name| async move {
        match bbs.mail.messages.file(slice::from_ref(&name), into, requester).await {
            Ok(filed) => Ok(said_of(&name, "filed as", &filed)),
            Err(why) => refused(&why, Command::File),
        }
    })
    .await
}

pub(super) async fn move_to(
    bbs: &Bbs,
    which: &Selection,
    into: &Area,
    requester: Requester,
) -> Result<Evaluated, Diagnostic> {
    each_chosen(bbs, slice::from_ref(which), requester, |name| async move {
        match bbs.mail.messages.move_to(slice::from_ref(&name), into, requester).await {
            Ok(moved) => Ok(said_of(&name, "moved to", &moved)),
            Err(why) => refused(&why, Command::File),
        }
    })
    .await
}

pub(super) async fn unfile(
    bbs: &Bbs,
    which: &[Selection],
    requester: Requester,
) -> Result<Evaluated, Diagnostic> {
    each_chosen(bbs, which, requester, |name| async move {
        match bbs.mail.messages.unfile(slice::from_ref(&name), requester).await {
            Ok(()) => Ok(format!("Message {name} taken out of its area.\n")),
            Err(why) => refused(&why, Command::File),
        }
    })
    .await
}

fn said_of(name: &Name, done: &str, places: &[Name]) -> String {
    places.iter().map(|place| format!("Message {name} {done} {place}.\n")).collect()
}
