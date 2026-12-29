// SPDX-License-Identifier: ISC

use station_api::v1;
use tonic::transport::Channel;

use urf::stationd::Error;
use urf_term::{Applied, Change, Charset, EchoPolicy, Keys, LineEnding, Mode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Written(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Delivered(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Terminal {
    pub mode: Mode,
    pub echo: Option<EchoPolicy>,
    pub line_ending: LineEnding,
    pub charset: Charset,
    pub delivered: Delivered,
    pub written: Written,
}

pub fn mode(mode: Mode) -> v1::Mode {
    match mode {
        Mode::Cooked => v1::Mode::Cooked,
        Mode::Raw => v1::Mode::Raw,
    }
}

pub fn echo(echo: Option<EchoPolicy>) -> v1::Echo {
    match echo {
        None => v1::Echo::None,
        Some(EchoPolicy::Character) => v1::Echo::Character,
        Some(EchoPolicy::Line) => v1::Echo::Line,
    }
}

pub fn line_ending(ending: LineEnding) -> v1::LineEnding {
    match ending {
        LineEnding::Cr => v1::LineEnding::Cr,
        LineEnding::Lf => v1::LineEnding::Lf,
        LineEnding::CrLf => v1::LineEnding::Crlf,
    }
}

pub fn charset(charset: Charset) -> v1::Charset {
    match charset {
        Charset::Ascii => v1::Charset::Ascii,
        Charset::Utf8 => v1::Charset::Utf8,
    }
}

pub fn keys(keys: Keys) -> v1::Keys {
    match keys {
        Keys::None => v1::Keys::None,
        Keys::Unix => v1::Keys::Unix,
    }
}

pub fn applied(applied: Applied) -> v1::Applied {
    v1::Applied { input: applied.read, partial_line: applied.partial_line }
}

pub fn read_applied(applied: v1::Applied) -> Applied {
    Applied { read: applied.input, partial_line: applied.partial_line }
}

pub fn read_mode(mode: v1::Mode) -> Option<Mode> {
    match mode {
        v1::Mode::Unspecified => None,
        v1::Mode::Cooked => Some(Mode::Cooked),
        v1::Mode::Raw => Some(Mode::Raw),
    }
}

pub fn read_echo(echo: v1::Echo) -> Option<Option<EchoPolicy>> {
    match echo {
        v1::Echo::Unspecified => None,
        v1::Echo::None => Some(None),
        v1::Echo::Character => Some(Some(EchoPolicy::Character)),
        v1::Echo::Line => Some(Some(EchoPolicy::Line)),
    }
}

pub fn read_line_ending(ending: v1::LineEnding) -> Option<LineEnding> {
    match ending {
        v1::LineEnding::Unspecified => None,
        v1::LineEnding::Cr => Some(LineEnding::Cr),
        v1::LineEnding::Lf => Some(LineEnding::Lf),
        v1::LineEnding::Crlf => Some(LineEnding::CrLf),
    }
}

pub fn read_charset(charset: v1::Charset) -> Option<Charset> {
    match charset {
        v1::Charset::Unspecified => None,
        v1::Charset::Ascii => Some(Charset::Ascii),
        v1::Charset::Utf8 => Some(Charset::Utf8),
    }
}

pub fn read_keys(keys: v1::Keys) -> Option<Keys> {
    match keys {
        v1::Keys::Unspecified => None,
        v1::Keys::None => Some(Keys::None),
        v1::Keys::Unix => Some(Keys::Unix),
    }
}

impl TryFrom<v1::Terminal> for Terminal {
    type Error = Error;

    fn try_from(terminal: v1::Terminal) -> Result<Self, Error> {
        Ok(Self {
            mode: read_mode(terminal.mode()).ok_or(Error::Malformed("mode"))?,
            echo: read_echo(terminal.echo()).ok_or(Error::Malformed("echo"))?,
            line_ending: read_line_ending(terminal.line_ending())
                .ok_or(Error::Malformed("line ending"))?,
            charset: read_charset(terminal.charset()).ok_or(Error::Malformed("charset"))?,
            delivered: Delivered(terminal.input),
            written: Written(terminal.output),
        })
    }
}

impl From<Terminal> for v1::Terminal {
    fn from(terminal: Terminal) -> Self {
        Self {
            mode: mode(terminal.mode).into(),
            echo: echo(terminal.echo).into(),
            line_ending: line_ending(terminal.line_ending).into(),
            charset: charset(terminal.charset).into(),
            input: terminal.delivered.0,
            output: terminal.written.0,
        }
    }
}

#[derive(Clone)]
pub struct Tty {
    client: v1::tty_client::TtyClient<Channel>,
}

impl Tty {
    pub fn new(channel: Channel) -> Self {
        Self { client: v1::tty_client::TtyClient::new(channel) }
    }

    pub async fn get(&mut self) -> Result<Terminal, Error> {
        self.client.get(v1::GetRequest {}).await?.into_inner().try_into()
    }

    pub async fn set_mode(&mut self, to: Mode, after: Written) -> Result<Applied, Error> {
        let request = v1::SetModeRequest { mode: mode(to).into(), output: after.0 };
        Ok(read_applied(self.client.set_mode(request).await?.into_inner()))
    }

    pub async fn set_echo(
        &mut self,
        to: Option<EchoPolicy>,
        after: Written,
    ) -> Result<Applied, Error> {
        let request = v1::SetEchoRequest { echo: echo(to).into(), output: after.0 };
        Ok(read_applied(self.client.set_echo(request).await?.into_inner()))
    }

    pub async fn set_charset(&mut self, to: Charset, after: Written) -> Result<Applied, Error> {
        let request = v1::SetCharsetRequest { charset: charset(to).into(), output: after.0 };
        Ok(read_applied(self.client.set_charset(request).await?.into_inner()))
    }

    pub async fn set_keys(&mut self, to: Keys, after: Written) -> Result<Applied, Error> {
        let request = v1::SetKeysRequest { keys: keys(to).into(), output: after.0 };
        Ok(read_applied(self.client.set_keys(request).await?.into_inner()))
    }

    pub async fn drain(&mut self, after: Written) -> Result<(), Error> {
        self.client.drain(v1::DrainRequest { output: after.0 }).await?;
        Ok(())
    }
}

impl urf_term::remote::Control for Tty {
    async fn apply(&mut self, change: Change, written: u64) -> Result<Applied, urf_term::Error> {
        let after = Written(written);
        let applied = match change {
            Change::Mode(to) => self.set_mode(to, after).await,
            Change::Echo(to) => self.set_echo(to, after).await,
            Change::Charset(to) => self.set_charset(to, after).await,
            Change::Keys(to) => self.set_keys(to, after).await,
        };
        applied.map_err(|e| {
            log::warn!("the line discipline did not take {change:?}: {e}");
            urf_term::Error::Disconnected
        })
    }

    async fn drain(&mut self, written: u64) -> Result<(), urf_term::Error> {
        Tty::drain(self, Written(written)).await.map_err(|_| urf_term::Error::Disconnected)
    }

    async fn echo(&mut self) -> Result<Option<EchoPolicy>, urf_term::Error> {
        self.get().await.map(|terminal| terminal.echo).map_err(|e| {
            log::warn!("the line discipline did not say whether it echoes: {e}");
            urf_term::Error::Disconnected
        })
    }
}

#[cfg(test)]
mod tests;
