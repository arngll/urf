// SPDX-License-Identifier: MIT

//! Design: [session-daemon](/docs/design/session-daemon.md), phase 4.

use std::sync::Arc;
use std::time::Duration;

mod support;
use support::*;

struct Station {
    _dir: tempfile::TempDir,
    telnet: u16,
    ssh: u16,
    echo: u16,
}

fn station() -> (Station, ChildGuard, ChildGuard) {
    let dir = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(dir.path());
    add_sysop(&dir.path().join("data"), "N7LEM", "s3cret");
    let noded = write_config(
        dir.path(),
        &format!(
            r#"
station {{
    callsign "N7LEM"
    storage "{}"
}}
{}
services {{
    telnet {{
        address tcp "127.0.0.1" 0
    }}
    ssh {{
        address tcp "127.0.0.1" 0
        host_key "{}"
    }}
    spawn "ECHO" {{
        command "/bin/cat"
        address tcp "127.0.0.1" 0
    }}
}}
"#,
            dir.path().join("data").display(),
            daemon.section(),
            dir.path().join("ssh_host_key").display()
        ),
    );
    let noded = spawn_noded(&noded);
    let asked = |service| daemon.child.bound(service, Duration::from_secs(10)).port();
    let station =
        Station { _dir: dir, telnet: asked("telnet"), ssh: asked("ssh"), echo: asked("ECHO") };
    (station, daemon.child, noded)
}

struct Trusting;

impl russh::client::Handler for Trusting {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _key: &russh::keys::ssh_key::PublicKey,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

async fn ssh_prompt(port: u16) -> Result<String, String> {
    let config = Arc::new(russh::client::Config::default());
    let mut caller = russh::client::connect(config, ("127.0.0.1", port), Trusting)
        .await
        .map_err(|e| format!("SSH connect: {e}"))?;
    let outcome = caller
        .authenticate_password("N7LEM", "s3cret")
        .await
        .map_err(|e| format!("SSH authenticate: {e}"))?;
    if !outcome.success() {
        return Err("the sysop's password was refused over SSH".into());
    }
    let mut shell = caller.channel_open_session().await.map_err(|e| format!("SSH session: {e}"))?;
    shell.request_shell(true).await.map_err(|e| format!("SSH shell: {e}"))?;
    let mut heard = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !String::from_utf8_lossy(&heard).contains("N7LEM > ") {
            match shell.wait().await {
                Some(russh::ChannelMsg::Data { data }) => heard.extend_from_slice(&data),
                Some(_) => {}
                None => break,
            }
        }
    })
    .await
    .map_err(|_| format!("no prompt over SSH: {:?}", String::from_utf8_lossy(&heard)))?;
    Ok(String::from_utf8_lossy(&heard).into_owned())
}

#[test]
fn telnet_and_ssh_reach_noded_through_usrv() {
    let (station, usrv, noded) = station();
    against(vec![usrv, noded], || {
        let mut user = login(station.telnet, "K1ABC")?;
        say(&mut user, "v");
        expect(&mut user, "noded", Duration::from_secs(5))?;
        say(&mut user, "b");

        let mut sysop = connect(station.telnet, Duration::from_secs(10));
        expect(&mut sysop, "user: ", Duration::from_secs(5))?;
        say(&mut sysop, "N7LEM");
        expect(&mut sysop, "password: ", Duration::from_secs(5))?;
        say(&mut sysop, "s3cret");
        expect(&mut sysop, "N7LEM > ", Duration::from_secs(5))?;
        say(&mut sysop, "b");

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let prompt = runtime.block_on(ssh_prompt(station.ssh))?;
        if !prompt.ends_with("N7LEM > ") {
            return Err(format!("the SSH shell did not end on the prompt: {prompt:?}"));
        }

        let mut echo = connect(station.echo, Duration::from_secs(10));
        expect(&mut echo, "user: ", Duration::from_secs(5))?;
        say(&mut echo, "K1ABC");
        say(&mut echo, "hello");
        expect(&mut echo, "hello\r\nhello\r\n", Duration::from_secs(5))?;
        Ok(())
    });
}
