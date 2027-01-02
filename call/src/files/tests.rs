// SPDX-License-Identifier: ISC

use std::time::Duration;

use tempfile::TempDir;

use super::*;

fn files() -> (TempDir, Files) {
    (tempfile::tempdir().unwrap(), Files::new(TimeZone::UTC))
}

fn block(octets: &'static [u8]) -> Block {
    Block::new(Bytes::from_static(octets)).unwrap()
}

fn read(files: &mut Files, from: u64, most: usize) -> Option<Came> {
    files.run(FileAct::Read { from, most: BlockLength::new(most).unwrap() })
}

#[test]
fn a_conversation_is_written_to_a_new_file_and_never_over_an_old_one() {
    let (dir, mut files) = files();
    let path = dir.path().join("net.log");
    let opened = files.run(FileAct::Log(LogAct::Open { path: path.clone() }));
    assert_eq!(opened, Some(Came::Logging { path: path.clone() }));
    assert_eq!(
        files.run(FileAct::Log(LogAct::Write { octets: Bytes::from_static(b"N7LEM>\x07") })),
        None
    );
    assert_eq!(
        files.run(FileAct::Log(LogAct::Write { octets: Bytes::from_static(b"lm\r") })),
        None
    );
    assert_eq!(files.run(FileAct::Log(LogAct::Close)), None);
    assert_eq!(
        files.run(FileAct::Log(LogAct::Write { octets: Bytes::from_static(b"later") })),
        None
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"N7LEM>\x07lm\r");

    let refused = files.run(FileAct::Log(LogAct::Open { path: path.clone() }));
    assert_eq!(refused, Some(Came::NotLogging { why: "net.log exists".to_owned() }));
    assert_eq!(std::fs::read(&path).unwrap(), b"N7LEM>\x07lm\r");
}

#[test]
fn a_file_of_text_is_read_in_blocks_up_to_its_end() {
    let (dir, mut files) = files();
    let path = dir.path().join("README");
    std::fs::write(&path, [b'a'; 1025]).unwrap();
    let opened = files.run(FileAct::OpenText { path: path.clone() });
    assert_eq!(opened, Some(Came::TextOpened { path }));
    let octets = Bytes::from_static(&[b'a'; 1024]);
    assert_eq!(files.run(FileAct::ReadText), Some(Came::Text { octets }));
    let octets = Bytes::from_static(b"a");
    assert_eq!(files.run(FileAct::ReadText), Some(Came::Text { octets }));
    assert_eq!(files.run(FileAct::ReadText), Some(Came::EndOfText));
}

#[test]
fn a_file_for_yapp_is_described_by_its_last_component_its_size_and_its_local_time() {
    let (dir, mut files) = files();
    let path = dir.path().join("A.ZIP");
    std::fs::write(&path, b"abcde").unwrap();
    let written = SystemTime::UNIX_EPOCH + Duration::from_secs(1_798_891_530);
    File::options().write(true).open(&path).unwrap().set_modified(written).unwrap();
    let header = Header {
        name: Name::new(b"A.ZIP").unwrap(),
        size: 5,
        modified: Some(Modified { date: 0x5E22, time: 0x60AF }),
    };
    assert_eq!(files.run(FileAct::OpenForYapp { path }), Some(Came::YappOpened { header }));
    let first = Came::Yapp { event: FileEvent::Block { block: block(b"abc") } };
    assert_eq!(read(&mut files, 0, 3), Some(first));
    let rest = Came::Yapp { event: FileEvent::Block { block: block(b"de") } };
    assert_eq!(read(&mut files, 3, 3), Some(rest));
    assert_eq!(read(&mut files, 5, 3), Some(Came::Yapp { event: FileEvent::EndOfFile }));
}

#[test]
fn a_file_that_is_missing_or_is_a_directory_cannot_be_sent() {
    let (dir, mut files) = files();
    let unusable = |why: &str| Some(Came::Unusable { why: why.to_owned() });
    let missing = dir.path().join("B.ZIP");
    let opened = files.run(FileAct::OpenForYapp { path: missing });
    assert_eq!(opened, unusable("there is no B.ZIP"));
    let directory = dir.path().join("files");
    std::fs::create_dir(&directory).unwrap();
    let opened = files.run(FileAct::OpenText { path: directory });
    assert_eq!(opened, unusable("files: not a file"));
}

#[test]
fn a_received_file_is_written_block_by_block_and_kept_once_it_is_closed() {
    let (dir, mut files) = files();
    let path = dir.path().join("A.ZIP");
    let opened = files.run(FileAct::Create { path: path.clone() });
    assert_eq!(opened, Some(Came::Yapp { event: FileEvent::Opened }));
    assert_eq!(files.run(FileAct::Write { block: block(b"abc") }), None);
    assert_eq!(files.run(FileAct::Write { block: block(b"de") }), None);
    assert_eq!(files.run(FileAct::Close), Some(Came::Yapp { event: FileEvent::Closed }));
    drop(files);
    assert_eq!(std::fs::read(path).unwrap(), b"abcde");
}

#[test]
fn a_received_file_never_replaces_one_that_exists() {
    let (dir, mut files) = files();
    let path = dir.path().join("A.ZIP");
    std::fs::write(&path, b"mine").unwrap();
    let why = Text::new("A.ZIP exists");
    let refused = Some(Came::Yapp { event: FileEvent::Refused { why } });
    assert_eq!(files.run(FileAct::Create { path: path.clone() }), refused);
    assert_eq!(files.run(FileAct::Remove), None);
    drop(files);
    assert_eq!(std::fs::read(path).unwrap(), b"mine");
}

#[test]
fn a_file_received_in_part_is_removed_when_it_is_given_up_and_when_the_program_leaves() {
    let (dir, mut files) = files();
    let path = dir.path().join("A.ZIP");
    files.run(FileAct::Create { path: path.clone() });
    files.run(FileAct::Write { block: block(b"abc") });
    assert_eq!(files.run(FileAct::Remove), None);
    assert!(!path.exists());
    files.run(FileAct::Create { path: path.clone() });
    assert!(path.exists());
    drop(files);
    assert!(!path.exists());
}
