// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use tokio::time::Instant;
use urf::circuit::pair;
use urf::station::testing::{id, who};
use urf::telemetry::testing::{keep_warnings, warnings_about};

use super::*;
use messagesd::test_util::served;
use messagesd_client::forward::session::CircuitLink;

const IDLE: Duration = Duration::from_secs(60);
const REFUSAL: &[u8] = b"\x05The station cannot check who you are right now. Call again later.";

fn linked() -> (CircuitLink, CircuitLink) {
    let (ours, theirs) = pair(8);
    (CircuitLink::new(ours, IDLE), CircuitLink::new(theirs, IDLE))
}

#[tokio::test(start_paused = true)]
async fn a_partner_is_told_to_call_again_when_userd_gives_no_challenge_within_five_seconds() {
    keep_warnings();
    let (users, _asked) = userd::test_util::client_withholding(&["Challenge"]);
    let forward = served().client.forward(&[]);
    let (mut ours, mut theirs) = linked();
    let remote = id("G4KLX-7");
    let answering = Answering { forward: &forward, auth: &users.auth, remote };
    let start = Instant::now();
    let calling = async {
        ours.send(framed(b"\x01G4KLX-7")).await.unwrap();
        Frames::default().next(&mut ours).await.unwrap()
    };
    let (answered, ()) = tokio::join!(calling, answer(&answering, &mut theirs));
    assert_eq!(Bytes::from(answered), REFUSAL);
    assert_eq!(start.elapsed(), Duration::from_secs(5));
    assert_eq!(
        warnings_about("G4KLX-7"),
        ["G4KLX-7 cannot be checked: userd did not answer within 5s"]
    );
}

#[tokio::test]
async fn a_partner_is_told_to_call_again_when_the_proof_is_not_checked_within_five_seconds() {
    keep_warnings();
    let (users, _asked) = userd::test_util::client_withholding(&["Prove"]);
    users.auth.set_password(&who("VK2DOT"), "s3cret").await.unwrap();
    let forward = served().client.forward(&[]);
    let (mut ours, mut theirs) = linked();
    let remote = id("VK2DOT-3");
    let answering = Answering { forward: &forward, auth: &users.auth, remote };
    let calling = async {
        let mut frames = Frames::default();
        ours.send(framed(b"\x01VK2DOT-3")).await.unwrap();
        let challenge = frames.next(&mut ours).await.unwrap();
        assert_eq!(challenge[0], 0x02);
        tokio::time::pause();
        let start = Instant::now();
        ours.send(framed(b"\x03\x00\x01\x02\x03")).await.unwrap();
        let answered = frames.next(&mut ours).await.unwrap();
        assert_eq!(start.elapsed().as_secs(), 5);
        answered
    };
    let (answered, ()) = tokio::join!(calling, answer(&answering, &mut theirs));
    assert_eq!(Bytes::from(answered), REFUSAL);
    assert_eq!(
        warnings_about("VK2DOT-3"),
        ["VK2DOT-3 cannot be checked: userd did not answer within 5s"]
    );
}
