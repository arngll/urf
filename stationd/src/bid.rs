// SPDX-License-Identifier: ISC

use sha2_11::{Digest, Sha256};
use urf::mail::forward::{self, Rejection};
use urf::types::message;

const DIGITS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const HASH_DIGITS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Isp,
    Nntp,
    Smtp,
}

impl Via {
    const fn prefix(self) -> &'static str {
        match self {
            Self::Isp => "ISP_",
            Self::Nntp => "NNTP",
            Self::Smtp => "SMTP",
        }
    }
}

pub fn of(via: Via, parts: &[&[u8]]) -> message::Bid {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    let digits: String = hash
        .finalize()
        .iter()
        .take(HASH_DIGITS)
        .map(|byte| char::from(DIGITS[usize::from(byte % 32)]))
        .collect();
    message::Bid::new(&format!("{}{digits}", via.prefix()))
        .expect("a BID the node makes has no spaces")
}

pub(crate) async fn stored(
    forward: &forward::Handle,
    delivery: urf::mail::Delivery,
) -> Result<(), forward::Error> {
    match forward.receive_message(delivery).await {
        Ok(_) | Err(forward::Error::Rejected(Rejection::DuplicateBid(_))) => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bid_is_twelve_characters_that_depend_on_where_each_part_ends() {
        assert_eq!(of(Via::Smtp, &[b"ab", b"c"]).as_str(), "SMTP0XMP2CYC");
        assert_eq!(of(Via::Nntp, &[b"a", b"bc"]).as_str(), "NNTPZF1FFS71");
        assert_eq!(of(Via::Isp, &[]).as_str(), "ISP_3G42RWWM");
    }
}
