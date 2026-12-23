// SPDX-License-Identifier: ISC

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
