// SPDX-License-Identifier: ISC

//! The mail system.
//!
//! The message store itself is messagesd's, the BBS (session tracking,
//! command dispatch) is in `messagesd-client`, and the interactive BBS
//! interface is in ubbnode's `bbs` module.

pub mod bbs_config;
pub mod delivery;
pub mod file;

pub use bbs_config::BbsConfig;
pub use delivery::Attachment;
pub use delivery::Delivery;

#[cfg(test)]
mod tests {
    use super::prefixed;

    #[test]
    fn a_subject_is_prefixed_once_whatever_the_case() {
        assert_eq!(prefixed("Hello", "Re:"), "Re: Hello");
        assert_eq!(prefixed("re: Hello", "Re:"), "re: Hello");
        assert_eq!(prefixed("RE:", "Re:"), "RE:");
        assert_eq!(prefixed("Re", "Re:"), "Re: Re");
        assert_eq!(prefixed("Fw: Hello", "FW:"), "Fw: Hello");
        assert_eq!(prefixed("Re: Hello", "FW:"), "FW: Re: Hello");
    }
}
