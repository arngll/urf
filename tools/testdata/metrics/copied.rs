#[cfg(test)]
mod copied {
    pub fn twice(x: u8) -> u8 {
        let a = x + 1;
        let b = a * 2;
        let c = b - 3;
        let d = c / 4;
        let e = d % 5;
        let f = e ^ 6;
        f
    }
}
