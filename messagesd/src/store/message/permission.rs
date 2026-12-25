// SPDX-License-Identifier: ISC

use messagesd_client::message::Requester;
use urf::store::error::StoreError;
use urf::types::message::{Area, Header, Type};

use super::Marking;

pub(super) fn sees_all(requester: &Requester) -> bool {
    matches!(requester, Requester::Sysop(_) | Requester::Station)
}

pub(super) fn may_open(requester: &Requester, area: &Area) -> bool {
    match area {
        Area::To(_) => true,
        Area::Sent(sender) => {
            sees_all(requester)
                || requester.callsign().is_some_and(|operator| sender.is(operator.as_str()))
        }
    }
}

pub(super) fn may_read(requester: &Requester, header: &Header) -> bool {
    sees_all(requester) || header.msg_type == Type::Bulletin || sent_or_receives(requester, header)
}

fn sent_or_receives(requester: &Requester, header: &Header) -> bool {
    requester.callsign().is_some_and(|operator| header.from.is(operator.as_str()))
        || receives(requester, header)
}

fn receives(requester: &Requester, header: &Header) -> bool {
    requester.callsign().is_some_and(|operator| header.dst.names(operator.as_str()))
}

pub(super) fn allow(
    requester: &Requester,
    marking: &Marking,
    header: &Header,
) -> Result<(), StoreError> {
    if *requester == Requester::Station {
        return Ok(());
    }
    let sysop = sees_all(requester);
    match marking {
        Marking::Kill | Marking::Unkill => {
            yours(sysop || sent_or_receives(requester, header), header)
        }
        Marking::Hold => {
            yours(sysop, header)?;
            applies(!header.held, header)
        }
        Marking::Release => {
            yours(sysop, header)?;
            applies(header.held, header)
        }
        Marking::Deliver => {
            applies(header.msg_type == Type::Traffic, header)?;
            yours(sysop || receives(requester, header), header)
        }
        Marking::Read(_) | Marking::Unread => {
            applies(header.msg_type == Type::Personal, header)?;
            yours(receives(requester, header), header)
        }
    }
}

fn yours(allowed: bool, header: &Header) -> Result<(), StoreError> {
    if allowed { Ok(()) } else { Err(StoreError::NotYours(header.id)) }
}

fn applies(in_state: bool, header: &Header) -> Result<(), StoreError> {
    if in_state { Ok(()) } else { Err(StoreError::WrongState(header.id)) }
}

#[cfg(test)]
mod tests {
    use urf::types::message::testing::{NOW, header};
    use urf::types::station::testing::who;

    use super::*;

    #[test]
    fn a_personal_message_is_readable_by_its_sender_its_recipient_and_the_sysop() {
        let msg = header(1, Type::Personal, "W1AW", "K1ABC", "", NOW);
        assert!(may_read(&Requester::User(who("w1aw")), &msg));
        assert!(may_read(&Requester::User(who("K1ABC")), &msg));
        assert!(may_read(&Requester::Sysop(who("N7LEM")), &msg));
        assert!(!may_read(&Requester::User(who("N7LEM")), &msg));
    }

    #[test]
    fn a_bulletin_is_readable_by_anyone() {
        let msg = header(1, Type::Bulletin, "W1AW", "WX", "", NOW);
        assert!(may_read(&Requester::User(who("N7LEM")), &msg));
        assert!(may_read(&Requester::Anonymous, &msg));
    }
}
