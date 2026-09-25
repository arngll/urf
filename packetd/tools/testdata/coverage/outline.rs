pub fn parity(n: u32) -> bool {
    n % 2 == 0
}

#[cfg(not(test))]
mod shipped {
    pub fn odd(n: u32) -> bool {
        !super::parity(n)
    }
}

#[cfg(test)]
mod tests;
