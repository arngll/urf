// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use modem_api::modem_client::ModemClient;
use modem_api::{Framing, Modulation, ReceiveRequest, TransmitRequest, TransmitResponse};
use tokio::sync::mpsc;
use tonic::Streaming;
use urf::ax25::codec::{Frame, Unnumbered};
use urf::station;
use urf_protocol::ax25::{
    ControlField, Final, Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

use crate::packetd::frames::rose_packet;
use interop::packetd::Address;

const TRIES: usize = 10;
const ANSWER: Duration = Duration::from_secs(3);
const HEARD: Duration = Duration::from_secs(30);

pub struct Peer {
    transmitting: mpsc::Sender<TransmitRequest>,
    results: Streaming<TransmitResponse>,
    channel: String,
    local: station::Id,
    remote: station::Id,
    frames: mpsc::Receiver<Result<Frame, Bytes>>,
    vs: Seq,
    vr: Seq,
    pub exchange: Vec<String>,
}

impl Peer {
    pub async fn attach(modem: &Address, channel: &str, local: &str, remote: &str) -> Self {
        let local = local.parse::<station::Id>().unwrap();
        let remote = remote.parse::<station::Id>().unwrap();
        let mut client = ModemClient::connect(modem.url()).await.expect("the modem answers");
        let mut received =
            client.receive_frames(ReceiveRequest {}).await.expect("frames").into_inner();
        let (transmitting, mut requests) = mpsc::channel(1);
        let requests = futures_util::stream::poll_fn(move |cx| requests.poll_recv(cx));
        let results = client.transmit(requests).await.expect("a transmit stream").into_inner();
        let (forward, frames) = mpsc::channel(64);
        let listened = channel.to_owned();
        tokio::spawn(async move {
            while let Ok(Some(heard)) = received.message().await {
                if heard.channel != listened {
                    continue;
                }
                let frame = Frame::parse(&heard.payload).map_err(|_| heard.payload);
                let ours =
                    frame.as_ref().map_or(true, |f| *f.dst_id() == local && *f.src_id() == remote);
                if ours && forward.send(frame).await.is_err() {
                    break;
                }
            }
        });
        Self {
            transmitting,
            results,
            channel: channel.to_owned(),
            local,
            remote,
            frames,
            vs: Seq::zero(Modulus::Mod8),
            vr: Seq::zero(Modulus::Mod8),
            exchange: Vec::new(),
        }
    }

    async fn transmit(&mut self, frame: Frame) {
        let request = TransmitRequest {
            channel: self.channel.clone(),
            modulation: Modulation::Afsk1200.into(),
            framing: Framing::Hdlc.into(),
            payload: frame.encode(),
            skip_persistence: false,
            longest_wait_ns: None,
        };
        self.transmitting.send(request).await.expect("the modem takes the frame");
        let answer = self.results.message().await.expect("the modem answers the frame");
        let sent = answer.expect("the transmit stream goes on");
        assert!(sent.accepted, "the modem refused a frame: {}", sent.error);
    }

    async fn answer(&mut self, kind: Unnumbered) {
        self.transmit(Frame::response_u(self.remote, self.local, kind, Final::Final)).await;
    }

    async fn acknowledge(&mut self, final_bit: Final) {
        let rr =
            Frame::response_s(self.remote, self.local, SupervisoryKind::Rr, self.vr, final_bit);
        self.transmit(rr).await;
    }

    pub async fn link(&mut self) {
        for _ in 0..TRIES {
            let sabm = Frame::command_u(self.remote, self.local, Unnumbered::Sabm, Poll::Poll);
            self.transmit(sabm).await;
            if let Ok(Some(frame)) = tokio::time::timeout(ANSWER, self.frames.recv()).await
                && let frame = decoded(frame)
                && matches!(frame.control(), ControlField::U { kind: UnnumberedKind::Ua, .. })
            {
                self.vs = Seq::zero(Modulus::Mod8);
                self.vr = Seq::zero(Modulus::Mod8);
                return;
            }
        }
        panic!("{} never answered {}'s SABM", self.remote, self.local);
    }

    pub async fn linked(&mut self) {
        loop {
            let frame = self.next_frame().await;
            match frame.control() {
                ControlField::U { kind: UnnumberedKind::Sabm, .. } => {
                    self.answer(Unnumbered::Ua).await;
                    self.vs = Seq::zero(Modulus::Mod8);
                    self.vr = Seq::zero(Modulus::Mod8);
                    return;
                }
                ControlField::U { kind: UnnumberedKind::Xid | UnnumberedKind::Sabme, .. } => {
                    self.answer(Unnumbered::Dm).await;
                }
                _ => {}
            }
        }
    }

    pub async fn send(&mut self, packet: &[u8]) {
        self.exchange.push(format!("{}>{} {}", self.local, self.remote, rose_packet(packet)));
        let i = Frame::command_i(
            self.remote,
            self.local,
            self.vs,
            self.vr,
            Poll::NoPoll,
            Pid::X25Plp,
            Bytes::copy_from_slice(packet),
        );
        self.vs = self.vs.next();
        self.transmit(i).await;
    }

    pub async fn heard(&mut self) -> Vec<u8> {
        loop {
            let frame = self.next_frame().await;
            match frame.control() {
                ControlField::I { ns, poll, .. } => {
                    let in_sequence = ns == self.vr;
                    if in_sequence {
                        self.vr = self.vr.next();
                    }
                    let final_bit = if poll.is_set() { Final::Final } else { Final::NotFinal };
                    self.acknowledge(final_bit).await;
                    if in_sequence && frame.pid() == Some(Pid::X25Plp) {
                        let packet = frame.info().to_vec();
                        self.exchange.push(format!(
                            "{}>{} {}",
                            self.remote,
                            self.local,
                            rose_packet(&packet)
                        ));
                        return packet;
                    }
                }
                ControlField::S { poll_final: PollFinal::Poll(Poll::Poll), .. } => {
                    self.acknowledge(Final::Final).await;
                }
                ControlField::U { kind: UnnumberedKind::Sabm, .. } => {
                    self.answer(Unnumbered::Ua).await;
                    self.vs = Seq::zero(Modulus::Mod8);
                    self.vr = Seq::zero(Modulus::Mod8);
                }
                ControlField::U { kind: UnnumberedKind::Disc, .. } => {
                    self.answer(Unnumbered::Ua).await;
                }
                _ => {}
            }
        }
    }

    async fn next_frame(&mut self) -> Frame {
        tokio::time::timeout(HEARD, self.frames.recv())
            .await
            .unwrap_or_else(|_| panic!("{} said nothing more: {:#?}", self.remote, self.exchange))
            .map(decoded)
            .expect("the modem's frames")
    }
}

fn decoded(frame: Result<Frame, Bytes>) -> Frame {
    frame.unwrap_or_else(|octets| panic!("no AX.25 frame on the channel: {octets:02x?}"))
}
