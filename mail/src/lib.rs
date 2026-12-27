// SPDX-License-Identifier: ISC

//! The mail system.
//!
//! The message store itself is messagesd's, and the interactive BBS
//! interface is in ubbnode's `bbs` module.

pub mod abtp;
pub mod attachment;
pub mod caller;
mod delivery;
pub mod email;
pub mod file;
pub mod ha;
pub mod message;

pub use caller::Caller;
pub use delivery::Attachment;
pub use delivery::Delivery;

pub fn one_line(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// `subject` under `tag` (`Re:` or `FW:`), unless it already is.
pub fn prefixed(subject: &str, tag: &str) -> String {
    if subject.get(..tag.len()).is_some_and(|head| head.eq_ignore_ascii_case(tag)) {
        subject.to_owned()
    } else {
        format!("{tag} {subject}")
    }
}

#[cfg(test)]
mod tests {
    use super::prefixed;

    #[test]
    fn a_subject_is_prefixed_once_whatever_the_case() {
        assert_eq!(prefixed(b"Hello", "Re:"), "Re: Hello");
        assert_eq!(prefixed(b"re: Hello", "Re:"), "re: Hello");
        assert_eq!(prefixed(b"RE:", "Re:"), "RE:");
        assert_eq!(prefixed(b"Re", "Re:"), "Re: Re");
        assert_eq!(prefixed(b"Fw: Hello", "FW:"), "Fw: Hello");
        assert_eq!(prefixed(b"Re: Hello", "FW:"), "FW: Re: Hello");
        assert_eq!(prefixed(b"Tr\xE8s bien", "Re:"), b"Re: Tr\xE8s bien");
        assert_eq!(prefixed(b"\xE8", "Re:"), b"Re: \xE8");
    }
}
