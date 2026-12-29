// SPDX-License-Identifier: ISC

//! FBB relay session mode, which receives mail offered over a session.
//!
//! Design: [forward-session](/docs/messagesd/design/forward-session.md)
//!
//! A forwarding partner announces itself by sending a SID as the first line
//! it writes.  The BBS recognizes the SID and switches to this mode, so the
//! SIDs have been exchanged by the time it runs: the BBS sent ours with its
//! welcome, followed by the prompt a LinBPQ caller waits for, and theirs is
//! the line that caused the switch.  The proposals and messages that follow
//! are handled by [`answer`](messagesd_client::forward::session::answer), which
//! runs over a [`Link`].  This module connects a session's [`Tty`] to it.
//!
//! stationd's `relay` serves the same protocol over TCP, and authenticates
//! the caller first.  Here the session has already identified the caller.

use crate::session::State;
use messagesd_client::forward::session as forward;
use urf_forward::fbb::sid::{Offer, SidFlags};
use urf_term::Tty;

use super::{Bridge, Leave, MailHandles, Mode};
use async_trait::async_trait;

/// Inbound FBB relay mode.
///
/// A new one is made for each forwarding session, which is over when the
/// partner has nothing left to propose.
pub(super) struct FbbRelayMode {
    mail: MailHandles,
    partner: Option<Offer>,
    theirs: SidFlags,
}

impl FbbRelayMode {
    pub(super) fn new(mail: MailHandles, partner: Option<Offer>, theirs: SidFlags) -> Self {
        Self { mail, partner, theirs }
    }
}

#[async_trait]
impl Mode for FbbRelayMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        let label = format!("BBS {}", state.id);
        let remote = state.id;
        let outcome = forward::answer(
            &self.mail.forward,
            &remote,
            state.caller(),
            &mut Bridge::new(tty, state),
            self.partner,
            &self.theirs,
        )
        .await;
        match outcome {
            Ok(end) => log::info!("{label}: forwarding session ended: {end:?}"),
            Err(e) => log::warn!("{label}: forwarding session failed: {e}"),
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    use crate::bbs::BbsConfig;
    use crate::session::Proven;
    use crate::session::mock_io::MockIo;
    use crate::test_util::{
        OnePacketEvery, TestStation, spawn_station, spawn_station_with_config, test_state,
        within_an_hour,
    };
    use bytes::Bytes;
    use messagesd_client::forward::session::Link;
    use tokio::time::Instant;
    use urf::circuit::{IdleLimit, Received};
    use urf::transport::Protocol;
    use urf_forward::fbb::lzhuf;
    use urf_forward::fbb::sid;
    use userd_client::auth::Roles;

    #[tokio::test]
    async fn a_kill_character_in_a_block_is_data() {
        let mut io = MockIo::new();
        io.push_bytes(b"FS Y\r\x01\x15\x17");
        let mut state = test_state();
        let mut bridge = Bridge::new(io.tty(), &mut state);

        let block = Bytes::from_static(b"FS Y\r\x01\x15\x17");
        assert_eq!(bridge.recv().await, Ok(Received::Data(block)));
    }

    #[tokio::test]
    async fn what_is_written_reaches_the_caller_as_it_is() {
        let mut io = MockIo::new();
        {
            let mut state = test_state();
            let mut bridge = Bridge::new(io.tty(), &mut state);
            bridge.send(Bytes::from_static(b"FS Y\r")).await.unwrap();
        }
        assert_eq!(io.take_output().await, vec!["FS Y\r".to_owned()]);
    }

    fn answering(station: &TestStation) -> FbbRelayMode {
        let theirs = sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap();
        FbbRelayMode::new(station.mail(), None, theirs)
    }

    #[tokio::test]
    async fn a_message_that_a_partner_forwards_is_listed_and_read_at_the_prompt_as_it_arrived() {
        let (station, _cancel) = spawn_station();
        let body = lzhuf::compress(b"D\xE9j\xE0", lzhuf::Framing::B0).unwrap();
        let sum = body.iter().fold(0u8, |sum, octet| sum.wrapping_add(*octet));
        let length = u8::try_from(body.len()).unwrap();
        let forwarded = [
            &b"FB B VK2DOT M\xDCNCHEN J\xD6RG 1_VK2DOT 4\rF> E3\r"[..],
            b"\x01\x11Tr\xE8s bien\x00000000\x00",
            &[0x02, length],
            &body,
            &[0x04, sum.wrapping_neg()],
            b"FQ\r",
        ];
        let mut io = MockIo::with_bytes(vec![&forwarded.concat()]);
        answering(&station).run(io.tty(), &mut test_state()).await;
        assert_eq!(io.take_octets().await, "FS +\rFF\r");

        let make = crate::bbs::mode::factory(
            station.mail(),
            station.messagesd.traffic.clone(),
            BbsConfig::default(),
        );
        let mut state = test_state();
        let mut mode = make(&state).await.unwrap();
        let mut io = MockIo::with_bytes(vec![b"AREA j\xD6rg\rL\rR 1\r/B\r"]);
        mode.run(io.tty(), &mut state).await;
        let expected: [&[u8]; 7] = [
            b"[ubb-0.1.0-FHB$]\nWelcome to the BBS, N7LEM.\n1 message, 0 new for you.\nN7LEM BBS> ",
            b"Area /J\xD6RG: 1 message, 1 new.\nN7LEM BBS> ",
            b"   ID Typ Stat From       To         Subject\n",
            b"    1 B   N    VK2DOT     J\xD6RG       Tr\xE8s bien\nN7LEM BBS> ",
            b"Message /J\xD6RG/1 B N\nFrom: VK2DOT\nTo: J\xD6RG @ M\xDCNCHEN\n",
            b"Subject: Tr\xE8s bien\n\nD\xE9j\xE0\n",
            b"N7LEM BBS> ",
        ];
        assert_eq!(io.take_octets().await, expected.concat());
    }

    #[tokio::test]
    async fn mail_for_the_internet_is_refused_to_a_program_whose_caller_has_not_proved_who_they_are()
     {
        let mut config = urf_config::testing::config_with_bbs();
        config.isp = Some(urf_config::IspConfig {
            smtp: None,
            pop3: None,
            gmail_mode: false,
            my_domain: String::new(),
            poll_interval: Duration::from_secs(600),
            remote_email: urf_mail::message::At::new("AMPR.ORG"),
        });
        let (station, _cancel) = spawn_station_with_config(config);
        let proposals = b"FA P N7LEM AMPR.ORG VK2DOT 1_N7LEM 4\r\
                          FA P N7LEM GB7XYZ VK2DOT 2_N7LEM 4\r\
                          F>\r";
        for (protocol, proven, answer) in [
            (Protocol::Telnet, Proven::Nothing, "FS -+\r"),
            (Protocol::Telnet, Proven::Callsign(Roles::default()), "FS ++\r"),
            (Protocol::Ax25, Proven::Nothing, "FS ++\r"),
        ] {
            let mut state = test_state().called_over(protocol);
            state.proven = proven;
            let mut io = MockIo::with_bytes(vec![proposals]);
            answering(&station).run(io.tty(), &mut state).await;
            assert_eq!(io.take_octets().await, answer, "{protocol:?} {proven:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_that_has_stopped_reading_is_given_up_on_at_the_idle_limit() {
        let (station, _cancel) = spawn_station();
        let mut io = MockIo::stopped_reading_after(b"FF\r").await;
        let mut state = test_state();
        state.idle_limit = IdleLimit::After(Duration::from_secs(300));
        let began = Instant::now();
        let mut mode = answering(&station);
        assert_eq!(within_an_hour(mode.run(io.tty(), &mut state)).await, None);
        assert_eq!(began.elapsed().as_secs(), 300);
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_is_waited_for_while_our_output_is_still_going_out_to_it() {
        let (station, _cancel) = spawn_station();
        let slow = OnePacketEvery {
            interval: Duration::from_secs(60),
            packets: 10,
            began: Instant::now(),
        };
        let mut io = MockIo::new();
        let partner = io.feed();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(800)).await;
            partner.send(Bytes::from_static(b"FF\r")).await.unwrap();
        });
        let mut state = test_state().carried_by(Some(Arc::new(slow)));
        state.idle_limit = IdleLimit::After(Duration::from_secs(300));
        let mut mode = answering(&station);
        assert_eq!(within_an_hour(mode.run(io.tty(), &mut state)).await, None);
        assert_eq!(io.take_output().await, ["FQ\r"]);
    }
}
