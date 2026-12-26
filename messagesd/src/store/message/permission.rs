// SPDX-License-Identifier: ISC

use messagesd_client::Refusal;
use messagesd_client::message::Requester;
use urf::station::Callsign;
use urf_mail::message::{Area, Header, Type};

use super::Marking;

pub(super) fn may_open(requester: &Requester, area: &Area) -> bool {
    requester.sees_all() || area.open_to(requester.callsign())
}

pub(super) fn user_of(requester: &Requester, area: &Area) -> Result<Callsign, Refusal> {
    area.user()
        .filter(|user| requester.sees_all() || requester.callsign() == Some(user))
        .ok_or_else(|| Refusal::AreaNotYours(area.clone()))
}

pub(super) fn may_read(requester: &Requester, header: &Header) -> bool {
    if requester.sees_all() {
        return true;
    }
    if header.held() && !sent(requester, header) {
        return false;
    }
    match header.msg_type {
        Type::Bulletin => true,
        Type::Traffic => matches!(requester, Requester::Handler(_)),
        Type::Personal => sent_or_receives(requester, header),
    }
}

pub(super) fn may_file(requester: &Requester, header: &Header) -> Result<(), Refusal> {
    yours(header.msg_type != Type::Traffic && may_read(requester, header), header)
}

pub(super) fn sent_or_receives(requester: &Requester, header: &Header) -> bool {
    sent(requester, header) || receives(requester, header)
}

fn sent(requester: &Requester, header: &Header) -> bool {
    requester.callsign().is_some_and(|operator| header.from.is(operator.as_str()))
}

fn receives(requester: &Requester, header: &Header) -> bool {
    requester.callsign().is_some_and(|operator| header.dst.names(operator.as_str()))
}

pub(super) fn allow(
    requester: &Requester,
    marking: &Marking,
    header: &Header,
) -> Result<(), Refusal> {
    if *requester == Requester::Station {
        return Ok(());
    }
    yours(may_read(requester, header), header)?;
    let sysop = requester.sees_all();
    match marking {
        Marking::Kill | Marking::Unkill => {
            let own = header.msg_type != Type::Traffic && sent_or_receives(requester, header);
            yours(sysop || own, header)
        }
        Marking::Hold => {
            yours(sysop, header)?;
            applies(!header.held(), header)
        }
        Marking::Release(_) => {
            yours(sysop, header)?;
            applies(header.held(), header)
        }
        Marking::Read(_) | Marking::Unread => {
            applies(header.msg_type == Type::Personal, header)?;
            yours(receives(requester, header), header)
        }
    }
}

fn yours(allowed: bool, header: &Header) -> Result<(), Refusal> {
    if allowed { Ok(()) } else { Err(Refusal::NotYours(header.id)) }
}

fn applies(in_state: bool, header: &Header) -> Result<(), Refusal> {
    if in_state { Ok(()) } else { Err(Refusal::WrongState(header.id)) }
}

#[cfg(test)]
mod tests {
    use urf::station::testing::who;
    use urf_mail::message::testing::{NOW, header};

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

    #[test]
    fn a_held_message_is_readable_by_its_sender_and_the_sysop_and_by_nobody_else() {
        for kind in [Type::Personal, Type::Bulletin] {
            let msg = Header { readable_at: None, ..header(1, kind, "W1AW", "K1ABC", "", NOW) };
            assert!(may_read(&Requester::User(who("W1AW")), &msg), "{kind}");
            assert!(may_read(&Requester::Sysop(who("N7LEM")), &msg), "{kind}");
            assert!(may_read(&Requester::Station, &msg), "{kind}");
            assert!(!may_read(&Requester::User(who("K1ABC")), &msg), "{kind}");
            assert!(!may_read(&Requester::Handler(who("K1ABC")), &msg), "{kind}");
            assert!(!may_read(&Requester::Anonymous, &msg), "{kind}");
        }
    }

    #[test]
    fn a_held_radiogram_is_not_readable_by_a_handler_who_did_not_send_it_or_by_a_user() {
        let msg =
            Header { readable_at: None, ..header(1, Type::Traffic, "W1AW", "K1ABC", "", NOW) };
        assert!(may_read(&Requester::Handler(who("W1AW")), &msg));
        assert!(may_read(&Requester::Sysop(who("N7LEM")), &msg));
        assert!(!may_read(&Requester::Handler(who("N7LEM")), &msg));
        assert!(!may_read(&Requester::User(who("W1AW")), &msg));
    }
}
