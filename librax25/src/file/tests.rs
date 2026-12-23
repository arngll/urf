// SPDX-License-Identifier: ISC

use libc::c_int;
use proptest::prelude::*;
use rax25_wire::ReplyHead;

use super::{Asked, Served, asked, creates, flags_of, served};
use crate::descriptor::Descriptor;
use crate::errno::Errno;
use crate::service::{Answer, Failure, OnExec};

const READ: c_int = libc::O_RDONLY;
const WRITE: c_int = libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC;
const APPEND: c_int = libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND;
const UPDATE: c_int = libc::O_RDWR | libc::O_CREAT | libc::O_TRUNC;

fn answered(reply: ReplyHead, attached: Option<c_int>) -> Served {
    served(Ok(Answer { reply, data_length: 0, attached: attached.map(Descriptor::new) }))
}

fn flags(mode: &str) -> Result<c_int, Errno> {
    flags_of(Some(mode.as_bytes()))
}

#[test]
fn opening_takes_a_mode_only_when_it_may_create_a_file() {
    assert!(creates(libc::O_WRONLY | libc::O_CREAT));
    assert!(creates(libc::O_RDWR | libc::O_TMPFILE));
    assert!(!creates(libc::O_RDWR | libc::O_TRUNC));
    assert!(!creates(libc::O_RDONLY));
}

#[test]
fn a_directory_is_opened_without_a_mode_though_o_tmpfile_has_its_flag() {
    assert!(!creates(libc::O_RDONLY | libc::O_DIRECTORY));
}

#[test]
fn a_file_under_proc_net_or_proc_sys_net_is_asked_for_when_it_is_only_read() {
    for path in [&b"/proc/net/ax25"[..], b"/proc/net/", b"/proc/sys/net/ax25/ax0/t1_timeout"] {
        let name = path.escape_ascii();
        assert_eq!(asked(path, READ), Asked::Lsockemud(OnExec::Keep), "{name}");
        let flags = READ | libc::O_CLOEXEC;
        assert_eq!(asked(path, flags), Asked::Lsockemud(OnExec::Close), "{name}");
    }
}

#[test]
fn any_other_file_is_the_kernels() {
    let paths = [&b""[..], b"/etc/services", b"/proc/net", b"/proc/network", b"proc/net/ax25"];
    for path in paths {
        assert_eq!(asked(path, READ), Asked::Kernel, "{}", path.escape_ascii());
    }
}

#[test]
fn a_file_that_is_to_be_written_is_the_kernels() {
    for flags in [libc::O_WRONLY, libc::O_RDWR, libc::O_WRONLY | libc::O_CLOEXEC] {
        assert_eq!(asked(b"/proc/sys/net/ax25/ax0/t1_timeout", flags), Asked::Kernel, "{flags:#o}");
    }
}

#[test]
fn a_file_lsockemud_has_is_the_descriptor_attached() {
    let done = ReplyHead::Done { result: 0 };
    assert_eq!(answered(done, Some(7)), Served::File(Descriptor::new(7)));
}

#[test]
fn a_file_whose_descriptor_was_lost_found_no_room_for_it() {
    let done = ReplyHead::Done { result: 0 };
    assert_eq!(answered(done, None), Served::Failed(Errno(libc::EMFILE)));
}

#[test]
fn a_file_lsockemud_does_not_have_is_the_kernels() {
    assert_eq!(answered(ReplyHead::Failed { errno: libc::ENOENT }, None), Served::Kernel);
}

#[test]
fn a_file_lsockemud_cannot_open_fails_as_the_reply_says() {
    let failed = ReplyHead::Failed { errno: libc::EACCES };
    assert_eq!(answered(failed, None), Served::Failed(Errno(libc::EACCES)));
    assert_eq!(answered(ReplyHead::Fill, None), Served::Failed(Errno(libc::EPROTO)));
}

#[test]
fn every_file_is_the_kernels_when_lsockemud_cannot_be_asked() {
    assert_eq!(served(Err(Failure::Absent)), Served::Kernel);
    assert_eq!(served(Err(Failure::Errno(Errno(libc::EINTR)))), Served::Kernel);
}

#[test]
fn the_first_letter_of_a_mode_is_how_the_file_is_opened() {
    assert_eq!(flags("r"), Ok(READ));
    assert_eq!(flags("w"), Ok(WRITE));
    assert_eq!(flags("a"), Ok(APPEND));
}

#[test]
fn a_plus_opens_the_file_for_both_reading_and_writing() {
    assert_eq!(flags("r+"), Ok(libc::O_RDWR));
    assert_eq!(flags("w+"), Ok(UPDATE));
    assert_eq!(flags("a+"), Ok(libc::O_RDWR | libc::O_CREAT | libc::O_APPEND));
}

#[test]
fn an_x_and_an_e_are_flags_wherever_they_come() {
    assert_eq!(flags("wx"), Ok(WRITE | libc::O_EXCL));
    assert_eq!(flags("re"), Ok(READ | libc::O_CLOEXEC));
    assert_eq!(flags("w+xe"), Ok(UPDATE | libc::O_EXCL | libc::O_CLOEXEC));
    assert_eq!(flags("wex+"), Ok(UPDATE | libc::O_EXCL | libc::O_CLOEXEC));
}

#[test]
fn letters_that_are_not_about_opening_change_nothing() {
    assert_eq!(flags("rb"), Ok(READ));
    assert_eq!(flags("rbm"), Ok(READ));
    assert_eq!(flags("r+b"), flags("rb+"));
    assert_eq!(flags("r,ccs=UTF-8"), Ok(READ));
}

#[cfg(target_env = "gnu")]
#[test]
fn glibc_reads_six_letters_after_the_first() {
    assert_eq!(flags("rbbbbbe"), Ok(READ | libc::O_CLOEXEC));
    assert_eq!(flags("rbbbbbbe"), Ok(READ));
    assert_eq!(flags("rbbbbb+"), Ok(libc::O_RDWR));
    assert_eq!(flags("rbbbbbb+"), Ok(READ));
}

#[cfg(target_env = "gnu")]
#[test]
fn glibc_reads_no_letter_after_a_comma() {
    assert_eq!(flags("rb+e"), Ok(libc::O_RDWR | libc::O_CLOEXEC));
    assert_eq!(flags("r,+e"), Ok(READ));
    assert_eq!(flags("rb+,e"), Ok(libc::O_RDWR));
}

#[cfg(not(target_env = "gnu"))]
#[test]
fn every_letter_of_a_mode_is_read_with_another_c_library() {
    assert_eq!(flags("rbbbbbbe"), Ok(READ | libc::O_CLOEXEC));
    assert_eq!(flags("r,+e"), Ok(libc::O_RDWR | libc::O_CLOEXEC));
}

#[test]
fn a_mode_that_does_not_begin_with_a_known_letter_is_invalid() {
    for mode in ["", "z", "+r", "br", "R", " r"] {
        assert_eq!(flags(mode), Err(Errno(libc::EINVAL)), "{mode:?}");
    }
    assert_eq!(flags_of(None), Err(Errno(libc::EINVAL)));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_mode_reads_as_the_letters_it_was_written_with(
        (access, opened, updated) in prop_oneof![
            Just(('r', READ, libc::O_RDWR)),
            Just(('w', WRITE, UPDATE)),
            Just(('a', APPEND, libc::O_RDWR | libc::O_CREAT | libc::O_APPEND)),
        ],
        update in any::<bool>(),
        exclusive in any::<bool>(),
        close_on_exec in any::<bool>(),
        others in "[bmct]{0,3}",
    ) {
        let mut mode = format!("{access}{others}");
        let mut expected = if update { updated } else { opened };
        if exclusive {
            mode.push('x');
            expected |= libc::O_EXCL;
        }
        if close_on_exec {
            mode.push('e');
            expected |= libc::O_CLOEXEC;
        }
        if update {
            mode.push('+');
        }
        prop_assert_eq!(flags(&mode), Ok(expected));
    }

    #[cfg(target_env = "gnu")]
    #[test]
    fn what_follows_the_seventh_letter_of_a_mode_changes_nothing(
        mode in "[rwa][bmctxe+]{6}",
        rest in "[a-z+,=]{0,16}",
    ) {
        prop_assert_eq!(flags(&format!("{mode}{rest}")), flags(&mode));
    }

    #[cfg(target_env = "gnu")]
    #[test]
    fn what_follows_a_comma_in_a_mode_changes_nothing(
        mode in "[rwa][bmctxe+]{0,5}",
        rest in "[a-z+,=]{0,16}",
    ) {
        prop_assert_eq!(flags(&format!("{mode},{rest}")), flags(&mode));
    }

    #[test]
    fn a_mode_of_any_octets_is_invalid_or_begins_with_a_known_letter(
        mode in proptest::collection::vec(any::<u8>(), 0..16),
    ) {
        let known = matches!(mode.first(), Some(b'r' | b'w' | b'a'));
        prop_assert_eq!(flags_of(Some(&mode)).is_ok(), known);
    }

    #[test]
    fn a_path_of_any_octets_is_asked_for_only_under_the_two_directories(
        path in prop_oneof![
            proptest::collection::vec(any::<u8>(), 0..32),
            "/proc/(sys/)?net/?[a-z0-9_/]{0,16}".prop_map(String::into_bytes),
        ],
        flags in any::<c_int>(),
    ) {
        if let Asked::Lsockemud(_) = asked(&path, flags) {
            prop_assert!(path.starts_with(b"/proc/net/") || path.starts_with(b"/proc/sys/net/"));
            prop_assert_eq!(flags & libc::O_ACCMODE, libc::O_RDONLY);
        }
    }
}
