// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Design: [session-daemon](/docs/design/session-daemon.md)

use std::path::PathBuf;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::Local;

pub async fn serve(
    local: Arc<Local>,
    path: PathBuf,
    cancel: CancellationToken,
) -> Result<(), std::io::Error> {
    let _ = (local, path, cancel);
    todo!("usrv-h6i.5")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{Flags, Identity, Remote, Verified, local::Sysop, store};
    use crate::types::crypto::srp;
    use crate::types::station;

    #[tokio::test]
    #[ignore]
    async fn a_remote_identity_answers_what_the_local_one_holds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usrv.sock");
        let sysop = Sysop::new(station::Id::parse("N7LEM").unwrap(), "s3cret");
        let local = Arc::new(Local::new(store::Handle::in_memory(), sysop));
        let cancel = CancellationToken::new();
        let served = tokio::spawn(serve(local, path.clone(), cancel.clone()));
        for _ in 0..50 {
            if path.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let remote = Remote::new(&path);

        assert_eq!(
            remote.verify("N7LEM", "s3cret").await.unwrap(),
            Verified::Authenticated { sysop: true }
        );
        assert!(remote.is_sysop("N7LEM").await.unwrap());
        remote.set_password("K1ABC", "hunter2").await.unwrap();
        assert_eq!(
            remote.verify("K1ABC", "hunter2").await.unwrap(),
            Verified::Authenticated { sysop: false }
        );
        assert_eq!(remote.verify("K1ABC", "nope").await.unwrap(), Verified::Failed);
        assert_eq!(remote.flags("K1ABC").await.unwrap(), Flags::HAS_PASSWORD | Flags::HAS_SRP);
        remote.set_flags("K1ABC", Flags::HAS_PASSWORD | Flags::DISABLED).await.unwrap();
        assert_eq!(remote.verify("K1ABC", "hunter2").await.unwrap(), Verified::Disabled);
        remote.set_ssh_keys("K1ABC", "ssh-ed25519 AAAA k1abc").await.unwrap();
        assert_eq!(remote.ssh_keys("K1ABC").await.unwrap(), "ssh-ed25519 AAAA k1abc");
        assert_eq!(remote.ssh_keys("W1AW").await.unwrap(), "");

        let challenge = remote.srp_challenge("N7LEM").await.unwrap().unwrap();
        let mut client = srp::ClientSession::new(b"N7LEM", b"s3cret");
        let m1 = client.process_challenge(&challenge.salt, &challenge.b_pub);
        let proven = remote
            .srp_prove(challenge.token, client.public_ephemeral(), &m1)
            .await
            .unwrap()
            .unwrap();
        client.verify_server(&proven.server_proof).unwrap();
        assert!(remote.srp_challenge("W1AW").await.unwrap().is_none());

        let positions = remote.sysop_challenge().await.unwrap().unwrap();
        let answer: String =
            positions.as_slice().iter().map(|&p| "s3cret".as_bytes()[p - 1] as char).collect();
        assert!(remote.sysop_answer(&positions, &answer).await.unwrap());
        assert!(!remote.sysop_answer(&positions, "zzzzz").await.unwrap());

        cancel.cancel();
        served.await.unwrap().unwrap();
        assert!(matches!(
            remote.is_sysop("N7LEM").await,
            Err(crate::identity::Error::Unavailable(_))
        ));
    }
}
