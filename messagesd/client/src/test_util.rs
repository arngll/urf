// SPDX-License-Identifier: ISC

use urf::station;

#[derive(Debug, Default)]
pub struct Recorded {
    pub delivered: Vec<urf_mail::Delivery>,
    pub confirmed: Vec<(urf_mail::message::Id, station::Id)>,
    pub outcomes: Vec<crate::fwd_history::Outcome>,
}

impl Recorded {
    pub fn bids(&self) -> Vec<String> {
        self.delivered
            .iter()
            .map(|delivery| delivery.bid.as_ref().map_or_else(String::new, ToString::to_string))
            .collect()
    }
}

pub fn no_reply() -> crate::Error {
    crate::Error::Call(urf::calls::Error::NoReply(urf::calls::WITHIN))
}

pub fn recording_forward(
    offer: Option<&'static str>,
    mut store: impl FnMut(
        &urf_mail::Delivery,
    ) -> Result<urf_mail::message::Id, crate::forward::Rejection>
    + Send
    + 'static,
) -> (crate::forward::Handle, tokio::task::JoinHandle<Recorded>) {
    use crate::forward::Command;
    use urf_forward::fbb::proposal::Disposition;
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let recorder = tokio::spawn(async move {
        let mut recorded = Recorded::default();
        while let Some(command) = rx.recv().await {
            match command {
                Command::Offer { reply, .. } => {
                    let _ = reply.send(Ok(offer.and_then(urf_forward::fbb::sid::parse_sid).map(
                        |sid| urf_forward::fbb::sid::Offer {
                            sid,
                            open_for: std::time::Duration::from_secs(120),
                        },
                    )));
                }
                Command::Dispositions { proposals, reply } => {
                    let _ = reply.send(Ok(vec![Disposition::Accept; proposals.len()]));
                }
                Command::ReceiveMessage { delivery, reply } => {
                    let _ = reply.send(store(&delivery));
                    recorded.delivered.push(delivery);
                }
                Command::ConfirmSent { msg_id, remote, reply } => {
                    recorded.confirmed.push((msg_id, remote));
                    let _ = reply.send(Ok(()));
                }
                Command::TxQueue { reply, .. } => {
                    let _ = reply.send(Ok(Vec::new()));
                }
                Command::Partner { reply, .. } => {
                    let _ = reply.send(Ok(None));
                }
                Command::RoutePending { reply } => {
                    let _ = reply.send(Ok(0));
                }
                Command::Reached { reply, .. } => {
                    let _ = reply.send(Ok(()));
                }
                Command::SessionEnded { outcome, reply, .. } => {
                    recorded.outcomes.push(outcome);
                    let _ = reply.send(Ok(()));
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        recorded
    });
    (crate::forward::Handle::new(tx), recorder)
}
