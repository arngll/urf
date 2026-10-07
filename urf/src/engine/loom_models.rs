// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use loom::sync::Arc;

use super::Ports;
use crate::transport;
use crate::types::port;

fn offered(nums: &[u16]) -> BTreeMap<port::Num, transport::Port> {
    nums.iter()
        .map(|&n| {
            let num = port::Num::new(n).expect("a port number");
            let port = transport::Port {
                name: format!("port{n}").into(),
                num,
                station: None,
                modem: "tw".into(),
                channel: format!("ch{n}"),
            };
            (num, port)
        })
        .collect()
}

fn nums(ports: &BTreeMap<port::Num, transport::Port>) -> Vec<u16> {
    ports.keys().map(|num| num.get()).collect()
}

#[test]
fn a_reader_sees_one_attachments_ports_whole_never_a_mixture() {
    loom::model(|| {
        let ports = Arc::new(Ports::default());
        ports.offer(offered(&[1, 2]));
        let attaching = {
            let ports = Arc::clone(&ports);
            loom::thread::spawn(move || ports.offer(offered(&[3, 4, 5])))
        };
        let seen = nums(&ports.offered());
        attaching.join().expect("the attaching thread");
        assert!(seen == [1, 2] || seen == [3, 4, 5], "a reader saw {seen:?}");
        assert_eq!(nums(&ports.offered()), [3, 4, 5]);
    });
}

#[test]
fn two_attachments_at_once_leave_one_of_them_whole() {
    loom::model(|| {
        let ports = Arc::new(Ports::default());
        let first = {
            let ports = Arc::clone(&ports);
            loom::thread::spawn(move || ports.offer(offered(&[1, 2])))
        };
        ports.offer(offered(&[3]));
        first.join().expect("the first attachment");
        let left = nums(&ports.offered());
        assert!(left == [1, 2] || left == [3], "the cache holds {left:?}");
    });
}
