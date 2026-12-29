// SPDX-License-Identifier: ISC

use bstr::BString;
use log::{info, warn};

use messagesd_client::message::Requester;
use messagesd_client::{Error, LARGEST};
use urf_forward::didadit::block::InfoFields;
use urf_forward::didadit::session::Action;
use urf_forward::didadit::session::DidaditSession;
use urf_mail::Delivery;
use urf_mail::{message, octets};

use super::{Leave, MailHandles, Mode};
use crate::mail;
use crate::session::{State, Stopped};
use async_trait::async_trait;
use urf_term::Tty;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Transfer {
    Download { message: message::Name, file: String },
    Upload,
}

#[derive(Debug, thiserror::Error)]
enum Failed {
    #[error("the other side hung up")]
    HungUp,
    #[error(transparent)]
    Stopped(#[from] Stopped),
    #[error(transparent)]
    Store(#[from] Error),
    #[error(transparent)]
    Rejected(#[from] messagesd_client::forward::Rejection),
    #[error("{0:?}")]
    Protocol(BString),
}

pub(super) struct DidaditMode {
    mail: MailHandles,
    transfer: Transfer,
}

impl DidaditMode {
    pub(crate) fn new(mail: MailHandles, transfer: Transfer) -> Self {
        Self { mail, transfer }
    }

    fn uploaded(&self, state: &State, filename: BString, received: Vec<u8>) -> Delivery {
        let operator = state.id.operator();
        Delivery {
            msg_type: message::Type::Personal,
            from: operator.into(),
            dst: message::Destination::Station { to: operator.into(), at: None },
            bid: Some(message::Bid::hashed(
                message::Origin::Didadit,
                &[
                    state.node_id().to_string().as_bytes(),
                    self.mail.clock.now().as_millisecond().to_string().as_bytes(),
                    operator.as_str().as_bytes(),
                ],
            )),
            subject: filename.into(),
            body: bytes::Bytes::from(received),
            attachments: Vec::new(),
        }
    }

    async fn run_inner(&self, tty: &mut Tty, state: &mut State) -> Result<BString, Failed> {
        match self.transfer.clone() {
            Transfer::Download { message, file } => {
                let operator = *state.id.operator();
                let requester = Requester::logged_in(operator, state.proven.roles());
                let body: Vec<u8> =
                    self.mail.messages.read_body(message.clone(), requester).await?.into();
                let info = InfoFields::for_body(file.clone().into(), &body, None)
                    .map_err(|e| Failed::Protocol(e.to_string().into()))?;
                let mut session = DidaditSession::new_sender(info, body);
                session.on_connected();
                let Action::Complete = exchange(&mut session, tty, state).await? else {
                    return Err(Failed::Protocol("the receiver sent data".into()));
                };
                let now = self.mail.clock.now();
                if let Err(e) = self.mail.messages.mark_shown(&message, now, requester).await {
                    warn!("marking message {message} read by {operator}: {e}");
                }
                Ok(octets::between("sent ", file, ""))
            }
            Transfer::Upload => {
                let mut session = DidaditSession::new_receiver(LARGEST);
                session.on_connected();
                let Action::Store { filename, body } = exchange(&mut session, tty, state).await?
                else {
                    return Err(Failed::Protocol("the receiver was told it had sent".into()));
                };
                let delivery = self.uploaded(state, filename.clone(), body);
                let stored = self.mail.messages.submit(state.caller(), delivery).await;
                match &stored {
                    Ok(_) => session.stored(),
                    Err(e) => session.not_stored(&e.to_string()),
                }
                let acknowledged = exchange(&mut session, tty, state).await;
                let operator = state.id.operator();
                let name = mail::name_as_sent(&self.mail.messages, stored?.id(), operator).await;
                acknowledged?;
                Ok(match name {
                    Some(name) => {
                        octets::between("stored ", filename, &format!(" as message {name}"))
                    }
                    None => octets::between("stored ", filename, ""),
                })
            }
        }
    }
}

async fn heard(
    session: &mut DidaditSession,
    tty: &mut Tty,
    state: &mut State,
) -> Result<(), Failed> {
    let mut chunk = [0u8; 4096];
    let output = state.output(tty);
    let n = state.unless_idle(output, tty.read_raw_bytes(&mut chunk)).await?;
    if n == 0 {
        return Err(Failed::HungUp);
    }
    state.touch();
    session.receive_bytes(&chunk[..n]);
    Ok(())
}

async fn exchange(
    session: &mut DidaditSession,
    tty: &mut Tty,
    state: &mut State,
) -> Result<Action, Failed> {
    loop {
        let actions = session.drain_actions();
        if actions.is_empty() {
            heard(session, tty, state).await?;
            continue;
        }
        for action in actions {
            match action {
                Action::Send(bytes) => {
                    let output = state.output_once_quiet(tty);
                    state.unless_idle(output, tty.send_raw(&bytes)).await?;
                }
                Action::Error(e) => return Err(Failed::Protocol(e)),
                ended @ (Action::Complete | Action::Store { .. }) => {
                    return Ok(ended);
                }
            }
        }
    }
}

#[async_trait]
impl Mode for DidaditMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        tty.set_mode(urf_term::Mode::Raw);
        let outcome = self.run_inner(tty, state).await;
        tty.set_mode(urf_term::Mode::Cooked);
        let said = match outcome {
            Ok(done) => {
                info!("DIDADIT {}: {done:?}", state.id);
                octets::between("*** DIDADIT: ", done, "")
            }
            Err(e) => {
                warn!("DIDADIT {}: {e}", state.id);
                match e {
                    Failed::Protocol(why) => octets::between("*** DIDADIT failed: ", why, ""),
                    e => format!("*** DIDADIT failed: {e}").into(),
                }
            }
        };
        let told = state.say(tty, said).await;
        told.is_ok().then_some(Leave::Back)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use crate::session::Proven;
    use crate::test_util::{FIVE_MINUTES, OnePacketEvery};
    use bytes::Bytes;
    use messagesd::test_util::{Served, make_places_unreadable, served, served_in};
    use tokio::sync::{mpsc, oneshot};
    use tokio::time::Instant;
    use urf::circuit::Outbound;
    use urf::station;
    use urf_forward::didadit::session::Action;
    use urf_mail::message;
    use urf_term::NetworkHandle;

    struct Wire(mpsc::UnboundedSender<Vec<u8>>);

    impl NetworkHandle for Wire {
        async fn write(&mut self, data: &[u8]) {
            let _ = self.0.send(data.to_vec());
        }
        async fn flush(&mut self, done: oneshot::Sender<()>) {
            let _ = done.send(());
        }
        async fn set_mode(&mut self, _mode: urf_term::Mode) {}
    }

    fn id(s: &str) -> station::Id {
        s.parse().unwrap()
    }

    #[tokio::test]
    async fn an_upload_names_its_bid_with_the_mail_clock() {
        let (ts, _cancel) = crate::test_util::spawn_station();
        let mode = DidaditMode::new(
            MailHandles {
                clock: urf::time::Clock::fixed(jiff::Timestamp::constant(
                    1_700_000_000,
                    123_000_000,
                )),
                messages: ts.messagesd.messages.clone(),
                profiles: ts.users.profiles.clone(),
                forward: ts.messagesd.forward(),
                auth: ts.users.auth.clone(),
            },
            Transfer::Upload,
        );
        let state = State::new(
            id("VK2DOT-7"),
            Proven::Nothing,
            id("N7LEM"),
            userd::test_util::sessions(),
            FIVE_MINUTES,
        );
        assert_eq!(
            mode.uploaded(&state, "notes.txt".into(), b"notes".to_vec()),
            Delivery {
                msg_type: message::Type::Personal,
                from: urf_mail::message::testing::originator("VK2DOT"),
                dst: urf_mail::message::testing::station("VK2DOT", ""),
                bid: message::Bid::new("DIDAF4EGJ5QK"),
                subject: "notes.txt".into(),
                body: Bytes::from_static(b"notes"),
                attachments: Vec::new(),
            }
        );
    }

    fn wired() -> (Tty, mpsc::Sender<Bytes>, mpsc::UnboundedReceiver<Vec<u8>>) {
        let (wire_tx, wire) = mpsc::unbounded_channel();
        let (reader, writer, feed) = urf_term::spawn(
            urf_term::Config {
                echo: None,
                line_ending: urf_term::LineEnding::Cr,
                mode: urf_term::Mode::Raw,
                charset: urf_term::Charset::Ascii,
            },
            Wire(wire_tx),
        );
        (Tty::new(reader, writer), feed, wire)
    }

    struct Uploaded {
        messagesd: Served,
        answer: Vec<u8>,
        told: Action,
        said: BString,
    }

    async fn next_write(wire: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> Vec<u8> {
        tokio::time::timeout(Duration::from_secs(5), wire.recv())
            .await
            .expect("the receiver went quiet")
            .expect("the receiver hung up")
    }

    async fn upload_to(messagesd: Served) -> Uploaded {
        let info = InfoFields::for_body("notes.txt".into(), b"notes", None).unwrap();
        upload_announced(messagesd, info).await
    }

    struct Uploading {
        feed: mpsc::Sender<Bytes>,
        wire: mpsc::UnboundedReceiver<Vec<u8>>,
        receiving: tokio::task::JoinHandle<Option<Leave>>,
    }

    fn uploading(messagesd: &Served) -> Uploading {
        let users = userd::test_util::served().client;
        let clock = jiff::Timestamp::constant(1_700_000_000, 123_000_000);
        let mail = MailHandles {
            clock: urf::time::Clock::fixed(clock),
            messages: messagesd.client.messages.clone(),
            profiles: users.profiles.clone(),
            forward: messagesd.client.forward(),
            auth: users.auth.clone(),
        };
        let (mut tty, feed, wire) = wired();
        let mut state = State::new(
            id("VK2DOT-7"),
            Proven::Nothing,
            id("N7LEM"),
            userd::test_util::sessions(),
            FIVE_MINUTES,
        );
        let mut mode = DidaditMode::new(mail, Transfer::Upload);
        let receiving = tokio::spawn(async move { mode.run(&mut tty, &mut state).await });
        Uploading { feed, wire, receiving }
    }

    async fn upload_announced(messagesd: Served, info: InfoFields) -> Uploaded {
        let Uploading { feed, mut wire, receiving } = uploading(&messagesd);

        let mut sender = DidaditSession::new_sender(info, b"notes".to_vec());
        sender.on_connected();
        let mut answer = Vec::new();
        let told = loop {
            let mut blocks = Vec::new();
            let mut told = None;
            for action in sender.drain_actions() {
                match action {
                    Action::Send(bytes) => blocks.extend(bytes),
                    other => told = Some(other),
                }
            }
            if let Some(told) = told {
                break told;
            }
            if !blocks.is_empty() {
                feed.send(Bytes::from(blocks)).await.unwrap();
                continue;
            }
            answer = next_write(&mut wire).await;
            sender.receive_bytes(&answer);
        };
        let said = BString::from(next_write(&mut wire).await);
        assert_eq!(receiving.await.unwrap(), Some(Leave::Back));
        Uploaded { messagesd, answer, told, said }
    }

    const FINACK: &[u8] = b"\xc0\x07\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\xc0";

    #[tokio::test]
    async fn an_upload_that_is_stored_is_acknowledged_and_named() {
        let upload = upload_to(served()).await;
        assert_eq!(upload.answer, FINACK);
        assert_eq!(upload.told, Action::Complete);
        assert_eq!(upload.said, "*** DIDADIT: stored notes.txt as message /VK2DOT/SENT/1");
        let stored = upload.messagesd.stores.messages.read_body(message::Id(1)).unwrap();
        assert_eq!(stored, "notes");
    }

    #[tokio::test]
    async fn an_upload_whose_name_is_not_utf_8_keeps_the_octets_of_its_name() {
        let info = urf_forward::didadit::block::decode_info(
            b"FILENAME=Gr\xFC\xDFe.txt\rFILESIZE=5\r\
              FILEMD5=4358b5009c67d0e31d7fbf1663fcd3bf\rVERSION=1\r",
        );
        let upload = upload_announced(served(), info.unwrap()).await;
        assert_eq!(upload.told, Action::Complete);
        assert_eq!(
            upload.said,
            &b"*** DIDADIT: stored Gr\xFC\xDFe.txt as message /VK2DOT/SENT/1"[..]
        );
        let headers = upload.messagesd.stores.messages.all_headers().unwrap();
        let [header] = &headers[..] else { panic!("{headers:?}") };
        assert_eq!(header.subject.as_bstr(), &b"Gr\xFC\xDFe.txt"[..]);
    }

    #[tokio::test]
    async fn an_upload_is_seen_in_the_senders_sent_area_and_new_in_their_own() {
        let upload = upload_to(served()).await;
        let requester = Requester::User(*id("VK2DOT").operator());
        let scope = messagesd_client::message::Scope { requester, killed: false };
        let new_in = async |area: &str| -> Vec<String> {
            let area = Box::new(message::Selection::Area(urf_mail::message::testing::area(area)));
            let new = message::Selection::And(area, Box::new(message::Selection::New));
            let entries = upload.messagesd.client.messages.select(&new, &scope).await.unwrap();
            entries.iter().map(|entry| entry.name.to_string()).collect()
        };
        assert_eq!(new_in("VK2DOT/SENT").await, [] as [String; 0]);
        assert_eq!(new_in("VK2DOT").await, ["/VK2DOT/1"]);
    }

    #[tokio::test]
    async fn an_upload_that_is_not_stored_is_answered_with_an_err_and_no_finack() {
        let messagesd = served();
        let known = message::New {
            bid: message::Bid::new("DIDAF4EGJ5QK"),
            ..urf_mail::message::testing::new_message(
                message::Type::Personal,
                "VK2DOT",
                "VK2DOT",
                "Earlier",
                NOW,
            )
        };
        messagesd.stores.messages.create_message(known, "earlier").unwrap();

        let upload = upload_to(messagesd).await;
        let refusal = [
            &b"\xc0\x03\x1b\x00\xc6\xe6\x00\x00\x00"[..],
            &[0; 16],
            b"duplicate BID: DIDAF4EGJ5QK\xc0",
        ]
        .concat();
        assert_eq!(upload.answer, refusal);
        assert_eq!(upload.told, Action::Error("remote error: duplicate BID: DIDAF4EGJ5QK".into()));
        assert_eq!(upload.said, "*** DIDADIT failed: duplicate BID: DIDAF4EGJ5QK");
        assert_eq!(upload.messagesd.client.messages.message_count().await.unwrap(), 1);
    }

    #[tokio::test]
    async fn an_upload_larger_than_the_station_stores_is_refused_before_it_is_sent() {
        let notes = InfoFields::for_body("notes.txt".into(), b"notes", None).unwrap();
        let info = InfoFields { file_size: 67_108_865, ..notes };
        let upload = upload_announced(served(), info).await;
        let why = "FILESIZE 67108865 is over the limit of 67108864 bytes";
        let refusal = [
            &b"\xc0\x03\x35\x00\x39\xac\x00\x00\x00"[..],
            &[0; 16],
            b"FILESIZE 67108865 is over the limit of 67108864 bytes\xc0",
        ]
        .concat();
        assert_eq!(upload.answer, refusal);
        assert_eq!(upload.told, Action::Error(format!("remote error: {why}").into()));
        assert_eq!(upload.said, format!("*** DIDADIT failed: {why}"));
    }

    const DISK_FULL_ERR: &[u8] =
        b"\xc0\x03\x0e\x00\x23\x64\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0disque plein \xE9\xc0";
    const DISK_FULL_SAID: &[u8] = b"*** DIDADIT failed: remote error: disque plein \xE9";

    #[tokio::test]
    async fn an_uploader_is_shown_the_octets_of_the_err_that_ended_the_upload() {
        let messagesd = served();
        let Uploading { feed, mut wire, receiving } = uploading(&messagesd);

        feed.send(Bytes::from_static(b"\n#DIDADIT#\n")).await.unwrap();
        assert_eq!(next_write(&mut wire).await, b"\n#OK#\n");
        feed.send(Bytes::from_static(DISK_FULL_ERR)).await.unwrap();
        assert_eq!(next_write(&mut wire).await, DISK_FULL_SAID);
        assert_eq!(receiving.await.unwrap(), Some(Leave::Back));
    }

    #[tokio::test]
    async fn a_downloader_is_shown_the_octets_of_the_err_that_ended_the_download() {
        let mut download = downloading().await;
        assert_eq!(next_write(&mut download.wire).await, b"\n#DIDADIT#\n");
        download.feed.send(Bytes::from_static(b"\n#OK#\n")).await.unwrap();
        next_write(&mut download.wire).await;
        download.feed.send(Bytes::from_static(DISK_FULL_ERR)).await.unwrap();
        assert_eq!(next_write(&mut download.wire).await, DISK_FULL_SAID);
        assert_eq!(download.sending.await.unwrap().0, Some(Leave::Back));
    }

    #[tokio::test]
    async fn an_upload_is_said_to_be_stored_when_its_places_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let messagesd = served_in(dir.path(), &id("N7LEM"));
        make_places_unreadable(dir.path());

        let upload = upload_to(messagesd).await;
        assert_eq!(upload.answer, FINACK);
        assert_eq!(upload.told, Action::Complete);
        assert_eq!(upload.said, "*** DIDADIT: stored notes.txt");
        let stored = upload.messagesd.stores.messages.read_body(message::Id(1)).unwrap();
        assert_eq!(stored, "notes");
    }

    struct Downloading {
        _station: crate::test_util::TestStation,
        messages: messagesd_client::message::Handle,
        name: message::Name,
        feed: mpsc::Sender<Bytes>,
        wire: mpsc::UnboundedReceiver<Vec<u8>>,
        sending: tokio::task::JoinHandle<(Option<Leave>, State)>,
        answers_after: Duration,
    }

    struct Received {
        filename: BString,
        body: Vec<u8>,
        acknowledgment: Bytes,
    }

    #[derive(Debug, PartialEq, Eq)]
    struct Marks {
        read_at: Option<jiff::Timestamp>,
        new: usize,
    }

    const NOW: jiff::Timestamp = jiff::Timestamp::constant(1_700_000_000, 0);

    async fn downloading() -> Downloading {
        downloading_over(None).await
    }

    async fn downloading_over(outbound: Option<Arc<dyn Outbound>>) -> Downloading {
        let (ts, _cancel) = crate::test_util::spawn_station();
        let messages = ts.messagesd.messages.clone();
        let new = urf_mail::message::testing::new_message(
            message::Type::Personal,
            "VK2DOT",
            "N7LEM",
            "Notes",
            NOW,
        );
        ts.store.messages.create_message(new, "hello over didadit").unwrap();
        let mail = MailHandles {
            clock: urf::time::Clock::fixed(NOW),
            messages: messages.clone(),
            profiles: ts.users.profiles.clone(),
            forward: ts.messagesd.forward(),
            auth: ts.users.auth.clone(),
        };
        let (mut tty, feed, wire) = wired();
        let mut state = State::new(
            id("N7LEM"),
            Proven::Nothing,
            id("VK2DOT"),
            userd::test_util::sessions(),
            FIVE_MINUTES,
        )
        .carried_by(outbound);
        let name = urf_mail::message::testing::name("N7LEM/1");
        let transfer = Transfer::Download { message: name.clone(), file: "1_Notes.txt".to_owned() };
        let mut mode = DidaditMode::new(mail, transfer);
        let sending = tokio::spawn(async move {
            let left = mode.run(&mut tty, &mut state).await;
            (left, state)
        });
        let answers_after = Duration::ZERO;
        Downloading { _station: ts, messages, name, feed, wire, sending, answers_after }
    }

    impl Downloading {
        async fn has_begun(&self) {
            while self.wire.is_empty() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }

        async fn receive(&mut self) -> Received {
            let mut receiver = DidaditSession::new_receiver(LARGEST);
            receiver.on_connected();
            loop {
                let mut answer = Vec::new();
                for action in receiver.drain_actions() {
                    match action {
                        Action::Send(bytes) => answer.extend(bytes),
                        Action::Store { filename, body } => {
                            receiver.stored();
                            let acknowledgment = acknowledgment(&mut receiver);
                            return Received { filename, body, acknowledgment };
                        }
                        other => panic!("the receiver was asked {other:?}"),
                    }
                }
                let answer = Bytes::from(answer);
                if !answer.is_empty() {
                    tokio::time::sleep(self.answers_after).await;
                    self.feed.send(answer).await.unwrap();
                }
                let bytes = tokio::time::timeout(Duration::from_secs(5), self.wire.recv())
                    .await
                    .expect("the sender went quiet")
                    .expect("the sender hung up");
                receiver.receive_bytes(&bytes);
            }
        }
    }

    fn acknowledgment(receiver: &mut DidaditSession) -> Bytes {
        let mut actions = receiver.drain_actions();
        assert_eq!(actions.pop(), Some(Action::Complete));
        let Some(Action::Send(finack)) = actions.pop() else { panic!("nothing was sent") };
        Bytes::from(finack)
    }

    async fn marks(messages: &messagesd_client::message::Handle, name: &message::Name) -> Marks {
        let requester = Requester::User(*id("N7LEM").operator());
        let header = messages.get_named(name, requester).await.unwrap();
        let scope = messagesd_client::message::Scope { requester, killed: false };
        let new = messages.select(&message::Selection::New, &scope).await.unwrap();
        Marks { read_at: header.read_at, new: new.len() }
    }

    #[tokio::test]
    async fn a_download_delivers_the_message_body_to_a_didadit_receiver() {
        let mut download = downloading().await;
        let received = download.receive().await;
        assert_eq!(received.filename, "1_Notes.txt");
        assert_eq!(received.body, b"hello over didadit");
        download.feed.send(received.acknowledgment).await.unwrap();
        assert_eq!(download.sending.await.unwrap().0, Some(Leave::Back));
    }

    #[tokio::test]
    async fn a_download_is_marked_read_and_seen_when_the_receiver_has_acknowledged_it() {
        let mut download = downloading().await;
        let received = download.receive().await;
        assert_eq!(
            marks(&download.messages, &download.name).await,
            Marks { read_at: None, new: 1 }
        );
        download.feed.send(received.acknowledgment).await.unwrap();
        assert_eq!(download.sending.await.unwrap().0, Some(Leave::Back));
        assert_eq!(
            marks(&download.messages, &download.name).await,
            Marks { read_at: Some(NOW), new: 0 }
        );
    }

    #[tokio::test]
    async fn a_transfer_longer_than_the_idle_limit_leaves_the_session_up() {
        let mut download = downloading().await;
        download.answers_after = Duration::from_secs(200);
        download.has_begun().await;
        tokio::time::pause();
        let received = download.receive().await;
        tokio::time::sleep(Duration::from_secs(200)).await;
        download.feed.send(received.acknowledgment).await.unwrap();
        tokio::time::resume();

        let (left, state) = download.sending.await.unwrap();
        assert_eq!(left, Some(Leave::Back));
        assert_eq!(
            marks(&download.messages, &download.name).await,
            Marks { read_at: Some(NOW), new: 0 }
        );
        assert!(!state.idle_timeout());
    }

    #[tokio::test]
    async fn a_download_waits_for_its_acknowledgment_while_its_blocks_are_still_going_out() {
        let slow = OnePacketEvery {
            interval: Duration::from_secs(60),
            packets: 10,
            began: Instant::now(),
        };
        let mut download = downloading_over(Some(Arc::new(slow))).await;
        let received = download.receive().await;
        tokio::time::pause();
        tokio::time::sleep(Duration::from_secs(800)).await;
        download.feed.send(received.acknowledgment).await.unwrap();
        tokio::time::resume();

        assert_eq!(download.sending.await.unwrap().0, Some(Leave::Back));
        assert_eq!(
            marks(&download.messages, &download.name).await,
            Marks { read_at: Some(NOW), new: 0 }
        );
    }

    #[tokio::test]
    async fn a_download_whose_blocks_no_longer_go_out_fails_at_the_idle_limit() {
        let stuck = OnePacketEvery {
            interval: Duration::from_secs(86_400),
            packets: 10,
            began: Instant::now(),
        };
        let mut download = downloading_over(Some(Arc::new(stuck))).await;
        download.receive().await;
        tokio::time::pause();
        assert_eq!(download.sending.await.unwrap().0, Some(Leave::Back));
        assert_eq!(
            download.wire.recv().await.as_deref(),
            Some(&b"*** DIDADIT failed: nothing has passed for 300s"[..])
        );
    }

    #[tokio::test]
    async fn a_download_cut_off_before_it_is_acknowledged_marks_nothing() {
        let mut download = downloading().await;
        download.receive().await;
        drop(download.feed);
        assert_eq!(download.sending.await.unwrap().0, Some(Leave::Back));
        assert_eq!(
            marks(&download.messages, &download.name).await,
            Marks { read_at: None, new: 1 }
        );
    }
}
