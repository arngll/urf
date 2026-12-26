// SPDX-License-Identifier: ISC

use std::path::Path;
use std::slice;

use messagesd_client::message::{self, Requester};
use messagesd_client::{Error, Refusal};

use super::{VPath, classify_path, directory_of};

#[derive(Debug, thiserror::Error)]
pub enum NotChanged {
    #[error("a directory cannot be made with that name")]
    NameNotAllowed,
    #[error("the directory is already there")]
    AlreadyThere,
    #[error("the directory is not empty")]
    NotEmpty,
    #[error("no such directory")]
    NoSuchDirectory,
    #[error("no such message")]
    NoSuchFile,
    #[error("not yours to change")]
    NotYours,
    #[error(transparent)]
    Store(Error),
}

impl From<Error> for NotChanged {
    fn from(error: Error) -> Self {
        match error {
            Error::Refused(Refusal::NotMakeable(_)) => Self::NameNotAllowed,
            Error::Refused(Refusal::AreaExists(_)) => Self::AlreadyThere,
            Error::Refused(Refusal::AreaNotEmpty(_)) => Self::NotEmpty,
            Error::Refused(Refusal::NoSuchArea(_)) => Self::NoSuchDirectory,
            Error::Refused(Refusal::NoneAt(_)) => Self::NoSuchFile,
            Error::Refused(
                Refusal::AreaNotYours(_) | Refusal::NotFiledIn(_) | Refusal::NotYours(_),
            ) => Self::NotYours,
            error => Self::Store(error),
        }
    }
}

pub async fn make_directory(
    messages: &message::Handle,
    path: &Path,
    requester: Requester,
) -> Result<(), NotChanged> {
    let VPath::Area(area) = classify_path(path) else {
        return Err(NotChanged::NameNotAllowed);
    };
    Ok(messages.make_area(&area, requester).await?)
}

pub async fn remove_directory(
    messages: &message::Handle,
    path: &Path,
    requester: Requester,
) -> Result<(), NotChanged> {
    let VPath::Area(area) = classify_path(path) else {
        return Err(NotChanged::NoSuchDirectory);
    };
    match messages.remove_area(&area, requester).await {
        Err(Error::Refused(Refusal::NotMakeable(_))) => Err(NotChanged::NotYours),
        removed => Ok(removed?),
    }
}

pub async fn move_file(
    messages: &message::Handle,
    src: &Path,
    dst: &Path,
    requester: Requester,
) -> Result<(), NotChanged> {
    let VPath::Message(name) = classify_path(src) else {
        return Err(NotChanged::NoSuchFile);
    };
    let VPath::Area(into) = dst.parent().map_or(VPath::NotFound, classify_path) else {
        return Err(NotChanged::NoSuchDirectory);
    };
    if let VPath::Area(area) = classify_path(dst)
        && directory_of(messages, &area, &requester).await?.is_some()
    {
        return Err(NotChanged::AlreadyThere);
    }
    messages.move_to(slice::from_ref(&name), &into, requester).await?;
    Ok(())
}
