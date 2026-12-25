// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stations_programs_are_beside_the_one_that_is_running() {
        let me = std::env::current_exe().unwrap();
        assert_eq!(directory().unwrap().join(me.file_name().unwrap()), me);
    }
}
