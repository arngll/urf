// SPDX-License-Identifier: ISC

use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rax25_wire::{Reply, Request};
use rustix::net::{AddressFamily, RecvFlags, SendFlags, SocketAddrUnix, SocketFlags, SocketType};
use tempfile::TempDir;

pub const PATIENCE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(20);
const SIOCGIFFLAGS: u64 = 0x8913;
const IFF_UP: u8 = 0x01;
const IFREQ: usize = 40;
const FLAGS: usize = 16;

pub struct Daemon {
    _directory: TempDir,
    path: PathBuf,
    child: Child,
}

impl Daemon {
    pub fn start(packetd: &urf::dial::Address, interfaces: &str, ready: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("lsockemud.sock");
        let config = directory.path().join("lsockemud.kdl");
        let text = format!(
            "daemon {{ address url \"{packetd}\"; }}\nsocket \"{}\"\n{interfaces}",
            path.display()
        );
        std::fs::write(&config, text).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_lsockemud"))
            .arg(&config)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("lsockemud starts");
        let mut daemon = Self { _directory: directory, path, child };
        daemon.wait_until_up(ready);
        daemon
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn stop(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    fn wait_until_up(&mut self, name: &str) {
        let deadline = Instant::now() + PATIENCE;
        while !self.up(name) {
            let exited = self.child.try_wait().unwrap();
            assert!(exited.is_none(), "lsockemud exited: {exited:?}");
            assert!(Instant::now() < deadline, "lsockemud never said {name} was up");
            thread::sleep(PAUSE);
        }
    }

    fn up(&self, name: &str) -> bool {
        let Some(connection) = connected(&self.path) else { return false };
        let mut ifreq = vec![0; IFREQ];
        ifreq[..name.len()].copy_from_slice(name.as_bytes());
        let request = Request::Interface { request: SIOCGIFFLAGS, argument: ifreq };
        rustix::net::send(&connection, &request.write(), SendFlags::NOSIGNAL).unwrap();
        let mut reply = vec![0; 256];
        let received = rustix::net::recv(&connection, &mut reply, RecvFlags::empty()).unwrap();
        match Reply::read(&reply[..received.0]) {
            Ok(Reply::Done { data, .. }) => {
                data.get(FLAGS).is_some_and(|flags| flags & IFF_UP != 0)
            }
            _ => false,
        }
    }
}

fn connected(path: &Path) -> Option<OwnedFd> {
    let connection = rustix::net::socket_with(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )
    .unwrap();
    rustix::net::connect(&connection, &SocketAddrUnix::new(path).unwrap()).ok()?;
    Some(connection)
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
