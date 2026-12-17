// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::*;

fn two() -> Listeners {
    let mut listeners = Listeners::default();
    listeners.add("telnet", "127.0.0.1:4242".parse().unwrap());
    listeners.add("ttylink.operator", "[::1]:22".parse().unwrap());
    listeners
}

fn published_in(dir: &tempfile::TempDir) -> camino::Utf8PathBuf {
    camino::Utf8PathBuf::from_path_buf(dir.path().join("stationd.ports")).unwrap()
}

#[test]
fn a_port_file_names_each_service_and_where_it_listens() {
    assert_eq!(
        two().to_string(),
        r#"[{"service":"telnet","address":"127.0.0.1:4242"},{"service":"ttylink.operator","address":"[::1]:22"}]"#
    );
}

#[test]
fn a_service_is_found_by_its_name_and_one_that_is_not_there_is_not() {
    let listeners = two();
    assert_eq!(listeners.at("telnet"), Some("127.0.0.1:4242".parse().unwrap()));
    assert_eq!(listeners.at("ttylink"), None);
}

#[test]
fn what_is_published_is_what_is_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = published_in(&dir);
    two().publish(Some(&path)).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap().parse::<Listeners>().unwrap(), two());
}

#[test]
fn a_port_file_that_is_already_there_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = published_in(&dir);
    std::fs::write(&path, "another's").unwrap();
    assert!(two().publish(Some(&path)).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "another's");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn every_list_of_listeners_reads_back(
        named in proptest::collection::vec((any::<String>(), any::<std::net::SocketAddrV4>()), 0..8)
    ) {
        let mut listeners = Listeners::default();
        for (service, address) in &named {
            listeners.add(service.as_str(), (*address).into());
        }
        prop_assert_eq!(listeners.to_string().parse::<Listeners>().unwrap(), listeners);
    }

    #[test]
    fn no_text_makes_reading_panic(text in any::<String>()) {
        let _ = text.parse::<Listeners>();
    }
}
