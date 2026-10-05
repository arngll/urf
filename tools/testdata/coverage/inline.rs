pub fn parity(n: u32) -> bool {
    n % 2 == 0
}

#[cfg(test)]
mod tests {
    #[test]
    fn even() {
        assert!(super::parity(2));
    }
}

#[cfg(test)]
// A comment between the attribute and the module.
#[allow(clippy::bool_assert_comparison)]
mod odd_tests {
    #[test]
    fn odd() {
        assert_eq!(super::parity(3), false);
    }
}
