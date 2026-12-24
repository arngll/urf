// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::time::Duration;

use internet_utils::session::Manager;
use internet_utils::station_socket::Directory;

use crate::terminal::Node;
use crate::{HttpState, Station};

pub(crate) fn state_for(ts: &messagesd::test_util::TestStation) -> HttpState {
    let sessions = userd::test_util::sessions();
    HttpState {
        clock: urf::types::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
        station: Station {
            my_id: ts.my_id,
            my_alias: None,
            config: ts.config.clone(),
            monitor_log: urf::monitor::MonitorLog::new(16),
            started_at: jiff::Timestamp::now(),
        },
        packetd: Arc::new(urf::packetd::testing::Double::offering().protocol()),
        sessions: sessions.clone(),
        users: ts.users.clone(),
        mheard: ts.mheard.clone(),
        messagesd: ts.messagesd.clone(),
        aprs: None,
        bbs: None,
        chat: None,
        forward: None,
        node: Node {
            manager: Manager::new(
                "/nonexistent/station.kdl".into(),
                sessions,
                Directory::default(),
                Duration::from_secs(1),
            ),
            ubbnode: "/nonexistent/ubbnode".into(),
        },
    }
}
