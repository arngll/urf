// SPDX-License-Identifier: ISC

use std::os::unix::fs::PermissionsExt as _;

use super::*;

fn config(storage: &str, rest: &str) -> Config {
    let text =
        format!("station {{ id \"N7LEM\"; storage \"{storage}\"; sockets \"/run/urf\" }}\n{rest}");
    urf_config::parse_kdl_station_config(&text).unwrap().into_config()
}

const SSH: &str = "services { ssh { address tcp \"127.0.0.1\" 22 } }";
const TTYLINK: &str = "ttylink { address tcp \"127.0.0.1\" 87; operator { address tcp \
                       \"127.0.0.1\" 9030; callsign \"KZ2X\"; slots 1; } }";

fn read(path: &Path) -> (PrivateKey, u32) {
    let key = PrivateKey::read_openssh_file(path).unwrap();
    (key, std::fs::metadata(path).unwrap().permissions().mode() & 0o777)
}

#[test]
fn the_host_key_is_the_configured_file_or_is_kept_with_the_stations_storage() {
    let named = "services { ssh { address tcp \"127.0.0.1\" 22; host_key \"/etc/urf/key\" } }";
    assert_eq!(at(&config("/var/lib/urf", named)).unwrap(), Path::new("/etc/urf/key"));
    let kept = at(&config("/var/lib/urf", SSH)).unwrap();
    assert_eq!(kept, Path::new("/var/lib/urf/ssh_host_key"));
}

#[test]
fn a_host_key_is_generated_once_and_only_its_owner_may_read_it() {
    for rest in [SSH, TTYLINK] {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("data");
        let config = config(storage.to_str().unwrap(), rest);
        prepare(&config).unwrap();
        let (generated, mode) = read(&storage.join("ssh_host_key"));
        assert_eq!(mode, 0o600);
        prepare(&config).unwrap();
        let (kept, _) = read(&storage.join("ssh_host_key"));
        assert_eq!(kept.public_key(), generated.public_key());
    }
}

#[test]
fn a_station_without_ssh_or_ttylink_generates_no_host_key() {
    let dir = tempfile::tempdir().unwrap();
    let storage = dir.path().join("data");
    prepare(&config(storage.to_str().unwrap(), "")).unwrap();
    assert!(!storage.join("ssh_host_key").exists());
}

#[test]
fn a_station_whose_storage_is_in_memory_has_a_new_key_each_time_it_starts() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(":memory:", SSH);
    config.storage.sockets = dir.path().to_owned();
    let path = dir.path().join("ssh_host_key");
    prepare(&config).unwrap();
    let (first, _) = read(&path);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    prepare(&config).unwrap();
    let (second, mode) = read(&path);
    assert_ne!(first.public_key(), second.public_key());
    assert_eq!(mode, 0o600);
}

#[test]
fn a_configured_key_that_does_not_exist_is_generated_there() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keys/ssh");
    let named = format!("services {{ ssh {{ address tcp \"127.0.0.1\" 22; host_key {path:?} }} }}");
    prepare(&config(":memory:", &named)).unwrap();
    assert_eq!(read(&path).1, 0o600);
}
