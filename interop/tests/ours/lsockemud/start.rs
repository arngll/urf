// SPDX-License-Identifier: ISC

use std::process::{Command, Output};

use testkit::packetd::Bins;
use tokio::runtime::Runtime;
use urf::packet::double::{Double, serve_at};
use urf::types::rose::Address;
use urf::types::station::testing::id;
use urf::wire::netrom::Node;
use urf::wire::rose;
use urf::wire::station::Identity;

fn refused_by_a_station_at(identity: Identity, interface: &str) -> Output {
    let packetd = Runtime::new().unwrap();
    let (double, recorder) = Double::recording();
    recorder.identity_as(identity);
    let address = packetd.block_on(serve_at(double));
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("lsockemud.kdl");
    let socket = directory.path().join("lsockemud.sock");
    let text = format!(
        r#"daemon {{ address url "{address}"; }}
socket "{}"
{interface}
"#,
        socket.display()
    );
    std::fs::write(&config, text).unwrap();
    let output = Command::new(Bins::from_env().bin("lsockemud"))
        .env("RUST_LOG", "off")
        .arg(&config)
        .output()
        .expect("lsockemud runs");
    assert!(!socket.exists());
    output
}

#[test]
fn lsockemud_refuses_a_netrom_interface_whose_address_the_station_is_not_configured_with() {
    let node = Node { id: id("KZ2X"), alias: None, addresses: [id("KZ2X-5")].into() };
    let nr0 = r#"interface "nr0" { netrom { id "KZ2X-2"; alias "KZNODE"; }; }"#;
    for netrom in [Some(node), None] {
        let output = refused_by_a_station_at(Identity { netrom, ..Identity::default() }, nr0);
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "Error: interface nr0 has the NET/ROM address KZ2X-2, which is not one of the \
             station's; add `address netrom \"KZ2X-2\"` to the `reserve` stanza of the \
             station's configuration\n"
        );
    }
}

#[test]
fn lsockemud_refuses_a_rose_interface_whose_address_the_station_is_not_configured_with() {
    let node = rose::Node {
        ax25: id("KZ2X"),
        address: Address::parse_str("3100123400").unwrap(),
        coverage: Vec::new(),
        far_ends: Default::default(),
    };
    let rose0 = r#"interface "rose0" { rose { address "3100123456"; }; }"#;
    for rose in [Some(node), None] {
        let output = refused_by_a_station_at(Identity { rose, ..Identity::default() }, rose0);
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "Error: interface rose0 has the ROSE address 3100123456, which is not one of the \
             station's; add `address rose \"3100123456\"` to the `reserve` stanza of the \
             station's configuration\n"
        );
    }
}
