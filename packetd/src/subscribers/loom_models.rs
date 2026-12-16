// SPDX-License-Identifier: ISC

//! Every interleaving of a publisher pruning its list while another
//! thread subscribes.

use super::{Subscribers, Told, Wants};

struct Everything;

impl Wants<u32> for Everything {
    fn wants(&self, _: &u32) -> bool {
        true
    }
}

/// Pruning a subscriber that went away never takes one that is still
/// listening: a thread that subscribes while a publish prunes hears
/// what is published after.
#[test]
fn pruning_never_takes_a_live_subscriber() {
    loom::model(|| {
        let subscribers: Subscribers<Everything, u32> = Subscribers::default();
        drop(subscribers.subscribe(Everything));
        let publishing = {
            let subscribers = subscribers.clone();
            loom::thread::spawn(move || subscribers.publish(&1, "test"))
        };
        let mut listening = subscribers.subscribe(Everything);
        publishing.join().expect("the publishing thread");
        subscribers.publish(&2, "test");
        let mut heard = Vec::new();
        while let Some(told) = listening.try_recv() {
            heard.push(told);
        }
        assert_eq!(heard.last(), Some(&Told::Item(2)));
    });
}
