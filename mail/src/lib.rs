// SPDX-License-Identifier: ISC

//! The mail system.
//!
//! The message store itself is messagesd's, and the interactive BBS
//! interface is in ubbnode's `bbs` module.

pub mod abtp;
pub mod attachment;
pub mod caller;
pub mod charset;
mod delivery;
pub mod email;
pub mod file;
mod gateway;
pub mod ha;
pub mod message;
pub mod octets;

use bstr::BString;

pub use caller::Caller;
pub use delivery::Attachment;
pub use delivery::Delivery;
pub use gateway::Gateway;

/// `subject` under `tag` (`Re:` or `FW:`), unless it already is.
pub fn prefixed(subject: &[u8], tag: &str) -> BString {
    if subject.get(..tag.len()).is_some_and(|head| head.eq_ignore_ascii_case(tag.as_bytes())) {
        subject.into()
    } else {
        [tag.as_bytes(), b" ", subject].concat().into()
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
