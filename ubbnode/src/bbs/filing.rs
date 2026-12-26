// SPDX-License-Identifier: ISC

use std::slice;

use messagesd_client::message::Requester;
use messagesd_client::{Error, Refusal};
use urf_mail::message::{Area, Name, Selection};

use super::commands::{area_counts, area_line, each_chosen, store_error};
use super::session::Bbs;
use crate::command::eval::Evaluated;
use crate::definitions::Diagnostic;

fn refused(why: Error) -> Result<String, Diagnostic> {
    Ok(match why {
        Error::Refused(Refusal::AreaNotYours(area)) => format!("Area {area} is not yours.\n"),
        Error::Refused(Refusal::AreaExists(area)) => format!("There is already an area {area}.\n"),
        Error::Refused(Refusal::NoSuchArea(area)) => format!("No area {area}.\n"),
        Error::Refused(Refusal::AreaNotEmpty(area)) => format!("Area {area} is not empty.\n"),
        Error::Refused(Refusal::NotFiledIn(area)) => {
            format!("Area {area} takes only the messages that belong in it.\n")
        }
        Error::Refused(Refusal::LastPlace(name)) => {
            format!("Message {name} is in no other area of its user's.  Move it or kill it.\n")
        }
        Error::Refused(Refusal::NoneAt(_)) => "Message not found.\n".to_owned(),
        Error::Refused(Refusal::NotYours(_)) => "Not authorized to file this message.\n".to_owned(),
        why => return Err(store_error(&why)),
    })
}

pub(super) async fn make_area(
    bbs: &Bbs,
    made: &Area,
    requester: Requester,
) -> Result<Evaluated, Diagnostic> {
    let said = match bbs.mail.messages.make_area(made, requester).await {
        Ok(()) => format!("Area {made} made.\n"),
        Err(Error::Refused(Refusal::NotMakeable(area))) => format!(
            "No area can be made with the name {area}.  A name is like /{}/SAVED.\n",
            bbs.user()
        ),
        Err(why) => refused(why)?,
    };
    Ok(Evaluated::text(said))
}

pub(super) async fn remove_area(
    bbs: &Bbs,
    here: &mut Area,
    removed: &Area,
    requester: Requester,
) -> Result<Evaluated, Diagnostic> {
    match bbs.mail.messages.remove_area(removed, requester).await {
        Ok(()) => {}
        Err(Error::Refused(Refusal::NotMakeable(area))) => {
            return Ok(Evaluated::text(format!("Area {area} cannot be removed.\n")));
        }
        Err(why) => return refused(why).map(Evaluated::text),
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
            Err(why) => refused(why),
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
            Err(why) => refused(why),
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
            Err(why) => refused(why),
        }
    })
    .await
}

fn said_of(name: &Name, done: &str, places: &[Name]) -> String {
    places.iter().map(|place| format!("Message {name} {done} {place}.\n")).collect()
}
