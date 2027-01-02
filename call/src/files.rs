// SPDX-License-Identifier: ISC

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use bytes::Bytes;
use jiff::tz::TimeZone;
use urf::yapp::FileEvent;
use urf::yapp::packet::{Block, BlockLength, Header, Modified, Name, Text};

use crate::conversation::{Came, FileAct, LogAct};
use crate::text::shown;

const TEXT_BLOCK: usize = 1024;

#[derive(Debug)]
pub(crate) struct Files {
    zone: TimeZone,
    log: Option<File>,
    source: Option<File>,
    created: Option<Created>,
}

#[derive(Debug)]
struct Created {
    file: File,
    path: PathBuf,
}

impl Files {
    pub(crate) fn new(zone: TimeZone) -> Self {
        Self { zone, log: None, source: None, created: None }
    }

    pub(crate) fn run(&mut self, act: FileAct) -> Option<Came> {
        match act {
            FileAct::Log(act) => self.log(act),
            FileAct::OpenText { path } => Some(self.open_text(path)),
            FileAct::ReadText => Some(self.read_text()),
            FileAct::OpenForYapp { path } => Some(self.open_for_yapp(&path)),
            FileAct::Read { from, most } => Some(yapp(self.read(from, most))),
            FileAct::Create { path } => Some(Came::Yapp { event: self.create(path) }),
            FileAct::Write { block } => {
                self.write(&block).err().map(|why| yapp(Err::<FileEvent, _>(why)))
            }
            FileAct::Close => Some(yapp(self.close())),
            FileAct::Remove => {
                self.remove();
                None
            }
        }
    }

    fn log(&mut self, act: LogAct) -> Option<Came> {
        match act {
            LogAct::Open { path } => Some(self.open_log(path)),
            LogAct::Write { octets } => self.write_log(&octets),
            LogAct::Close => {
                self.log = None;
                None
            }
        }
    }

    fn open_log(&mut self, path: PathBuf) -> Came {
        match File::create_new(&path) {
            Ok(file) => {
                self.log = Some(file);
                Came::Logging { path }
            }
            Err(why) => {
                self.log = None;
                Came::NotLogging { why: about(&path, &why) }
            }
        }
    }

    fn write_log(&mut self, octets: &Bytes) -> Option<Came> {
        let why = self.log.as_mut()?.write_all(octets).err()?;
        self.log = None;
        Some(Came::NotLogging { why: why.to_string() })
    }

    fn open_text(&mut self, path: PathBuf) -> Came {
        match opened(&path) {
            Ok((file, _)) => {
                self.source = Some(file);
                Came::TextOpened { path }
            }
            Err(why) => Came::Unusable { why: about(&path, &why) },
        }
    }

    fn read_text(&mut self) -> Came {
        match self.read_up_to(TEXT_BLOCK) {
            Ok(octets) if octets.is_empty() => Came::EndOfText,
            Ok(octets) => Came::Text { octets },
            Err(why) => Came::Unusable { why: why.to_string() },
        }
    }

    fn open_for_yapp(&mut self, path: &Path) -> Came {
        let header = opened(path).and_then(|(file, about)| {
            let name = Name::new(path.file_name().unwrap_or_default().as_bytes());
            let name = name.map_err(|why| io::Error::other(why.to_string()))?;
            let modified = about.modified().ok().and_then(|at| self.local(at));
            self.source = Some(file);
            Ok(Header { name, size: about.len(), modified })
        });
        match header {
            Ok(header) => Came::YappOpened { header },
            Err(why) => Came::Unusable { why: about(path, &why) },
        }
    }

    fn local(&self, at: SystemTime) -> Option<Modified> {
        let at = jiff::Timestamp::try_from(at).ok()?;
        Some(self.zone.to_datetime(at).into())
    }

    fn read(&mut self, from: u64, most: BlockLength) -> io::Result<FileEvent> {
        self.source.as_mut().ok_or(io::ErrorKind::NotFound)?.seek(SeekFrom::Start(from))?;
        let octets = self.read_up_to(most.octets())?;
        Ok(Block::new(octets).map_or(FileEvent::EndOfFile, |block| FileEvent::Block { block }))
    }

    fn read_up_to(&mut self, most: usize) -> io::Result<Bytes> {
        let file = self.source.as_mut().ok_or(io::ErrorKind::NotFound)?;
        let mut octets = Vec::with_capacity(most);
        file.take(most as u64).read_to_end(&mut octets)?;
        Ok(octets.into())
    }

    fn create(&mut self, path: PathBuf) -> FileEvent {
        match File::create_new(&path) {
            Ok(file) => {
                self.created = Some(Created { file, path });
                FileEvent::Opened
            }
            Err(why) => FileEvent::Refused { why: Text::new(about(&path, &why)) },
        }
    }

    fn write(&mut self, block: &Block) -> io::Result<()> {
        let created = self.created.as_mut().ok_or(io::ErrorKind::NotFound)?;
        created.file.write_all(block.octets())
    }

    fn close(&mut self) -> io::Result<FileEvent> {
        self.created.as_ref().ok_or(io::ErrorKind::NotFound)?.file.sync_all()?;
        self.created = None;
        Ok(FileEvent::Closed)
    }

    fn remove(&mut self) {
        if let Some(created) = self.created.take() {
            let _ = std::fs::remove_file(created.path);
        }
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        self.remove();
    }
}

fn yapp(event: io::Result<FileEvent>) -> Came {
    Came::Yapp { event: event.unwrap_or_else(|why| FileEvent::Failed { why: why.to_string() }) }
}

fn opened(path: &Path) -> io::Result<(File, std::fs::Metadata)> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(io::Error::other("not a file"));
    }
    let file = File::open(path)?;
    let about = file.metadata()?;
    Ok((file, about))
}

fn about(path: &Path, why: &io::Error) -> String {
    let name = path.file_name().map_or(path.as_os_str().as_bytes(), OsStr::as_bytes);
    match why.kind() {
        io::ErrorKind::AlreadyExists => format!("{} exists", shown(name)),
        io::ErrorKind::NotFound => format!("there is no {}", shown(name)),
        _ => format!("{}: {why}", shown(name)),
    }
}

#[cfg(test)]
mod tests;
