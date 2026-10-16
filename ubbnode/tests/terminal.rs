// SPDX-License-Identifier: ISC

//! Design: [session-daemon](/docs/stationd/design/session-daemon.md).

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
    let dir = scratch_dir();
    let daemon = Daemon::start(dir.path());
    add_sysop(&dir.path().join("data"), "N7LEM", "s3cret");
    let ubbnode = write_config(
        dir.path(),
        &format!(
            r#"
{}{}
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
            support::station(&dir.path().join("data")),
            daemon.section(),
            dir.path().join("ssh_host_key").display()
        ),
    );
    let ubbnode = spawn_ubbnode(&ubbnode);
    let asked = |service| daemon.child.bound(service, Duration::from_secs(10)).port();
    let station =
        Station { _dir: dir, telnet: asked("telnet"), ssh: asked("ssh"), echo: asked("ECHO") };
    (station, daemon.child, ubbnode)
}

struct Trusting;

impl russh::client::Handler for Trusting {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _key: &russh::keys::PublicKeyOrCertificate,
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
    let prompt = String::from_utf8_lossy(&heard).into_owned();
    shell.data(&b"b\r"[..]).await.map_err(|e| format!("SSH bye: {e}"))?;
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(message) = shell.wait().await {
            if matches!(message, russh::ChannelMsg::Eof | russh::ChannelMsg::Close) {
                return;
            }
        }
    })
    .await
    .map_err(|_| "the SSH shell stayed open after B".to_owned())?;
    Ok(prompt)
}

fn hung_up(stream: &mut std::net::TcpStream) -> Result<(), String> {
    use std::io::Read;
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut rest = Vec::new();
    stream
        .read_to_end(&mut rest)
        .map(drop)
        .map_err(|e| format!("the station did not hang up: {e}; got {rest:?}"))
}

#[test]
fn telnet_and_ssh_reach_ubbnode_through_stationd() {
    let (station, stationd, ubbnode) = station();
    against(vec![stationd, ubbnode], || {
        let mut user = login(station.telnet, "K1ABC")?;
        say(&mut user, "v");
        expect(&mut user, "unode", Duration::from_secs(5))?;
        say(&mut user, "b");
        hung_up(&mut user)?;

        let mut sysop = connect(station.telnet, Duration::from_secs(10));
        expect(&mut sysop, "user: ", Duration::from_secs(5))?;
        say(&mut sysop, "N7LEM");
        expect(&mut sysop, "password: ", Duration::from_secs(5))?;
        say(&mut sysop, "s3cret");
        expect(&mut sysop, "N7LEM > ", Duration::from_secs(5))?;
        say(&mut sysop, "b");
        hung_up(&mut sysop)?;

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

#[test]
fn plain_telnet_reaches_the_login_prompt_beside_a_tls_listener() {
    let dir = scratch_dir();
    let daemon = Daemon::start(dir.path());
    let ubbnode = write_config(
        dir.path(),
        &format!(
            r#"
{}{}
tls {{
    auto_cert #true
}}
services {{
    telnet {{
        address tcp "127.0.0.1" 0
    }}
    spawn "ECHO" {{
        command "/bin/cat"
        address tcp "127.0.0.1" 0 {{ tls {{}} }}
    }}
}}
"#,
            support::station(&dir.path().join("data")),
            daemon.section(),
        ),
    );
    let ubbnode = spawn_ubbnode(&ubbnode);
    let asked = |service| daemon.child.bound(service, Duration::from_secs(10)).port();
    let (telnet, echo) = (asked("telnet"), asked("ECHO"));
    against(vec![daemon.child, ubbnode], || {
        let mut plain = connect(telnet, Duration::from_secs(10));
        expect(&mut plain, "user: ", Duration::from_secs(5))?;

        let mut secured = connect(echo, Duration::from_secs(10));
        say(&mut secured, "K1ABC");
        match expect(&mut secured, "user: ", Duration::from_secs(2)) {
            Ok(heard) => Err(format!("the TLS listener answered in the clear: {heard:?}")),
            Err(_) => Ok(()),
        }
    });
}

#[test]
fn ubbnode_answers_telnet_again_once_stationd_restarts() {
    let dir = scratch_dir();
    let daemon = Daemon::start(dir.path());
    let ubbnode = write_config(
        dir.path(),
        &format!(
            r#"
{}{}
services {{
    telnet {{
        address tcp "127.0.0.1" 0
    }}
}}
"#,
            support::station(&dir.path().join("data")),
            daemon.section(),
        ),
    );
    let ubbnode = spawn_ubbnode(&ubbnode);
    let first = daemon.child.bound("telnet", Duration::from_secs(10)).port();
    let mut before = match login(first, "K1ABC") {
        Ok(before) => before,
        Err(e) => return against(vec![daemon.child, ubbnode], || Err(e)),
    };
    daemon.child.sigterm();
    let stopped = daemon.child.wait_exit(Duration::from_secs(10));
    assert!(stopped.status.success(), "stationd stopped: {:?}", stopped.status);
    let again = Daemon::start(dir.path());
    let second = again.child.bound("telnet", Duration::from_secs(20)).port();
    against(vec![again.child, ubbnode], || {
        hung_up(&mut before)?;
        let mut user = login(second, "K1ABC")?;
        say(&mut user, "b");
        hung_up(&mut user)
    });
}
