// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

pub mod tables;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    elements: Vec<String>,
    local: bool,
}

impl Address {
    pub fn of_message(at: &str, four_char_cont: bool) -> Option<Self> {
        let _ = (at, four_char_cont);
        todo!("usrv-e5w.6.1")
    }

    pub fn of_route(text: &str, four_char_cont: bool) -> Option<Self> {
        let _ = (text, four_char_cont);
        todo!("usrv-e5w.6.1")
    }

    pub fn elements(&self) -> &[String] {
        &self.elements
    }

    pub fn at_bbs(&self) -> &str {
        self.elements.last().map_or("", String::as_str)
    }

    pub fn is_local(&self) -> bool {
        self.local
    }

    pub fn covers(&self, other: &Address) -> bool {
        let _ = other;
        todo!("usrv-e5w.6.1")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elements(at: &str, four_char_cont: bool) -> Vec<String> {
        Address::of_message(at, four_char_cont).unwrap().elements().to_vec()
    }

    fn route(text: &str) -> Address {
        Address::of_route(text, false).unwrap()
    }

    #[test]
    #[ignore = "usrv-e5w.6.1"]
    fn an_address_that_names_a_country_or_a_continent_reaches_the_world() {
        assert_eq!(
            elements("VK2DOT.NSW.AUS", false),
            ["WW", "OC", "AUS", "NSW", "VK2DOT"],
            "AUS is a country, and its continent and the world complete it"
        );
        assert_eq!(
            elements("VK2DOT.NSW.AUS.OC", false),
            ["WW", "OC", "AUS", "NSW", "VK2DOT"],
            "the same address, said in full but for the world"
        );
        assert_eq!(elements("GBR", false), ["WW", "EU", "GBR"]);
        assert_eq!(elements("WW", false), ["WW"]);
        assert_eq!(elements("ALL.WWW", false), ["WW", "ALL"], "WWW is the world by another name");
        assert_eq!(Address::of_message("", false), None, "no BBS is no address");
    }

    #[test]
    #[ignore = "usrv-e5w.6.1"]
    fn a_continent_is_said_the_way_the_operator_asks() {
        assert_eq!(elements("N7LEM.#AZ.USA.NOAM", false), ["WW", "NA", "USA", "#AZ", "N7LEM"]);
        assert_eq!(elements("N7LEM.#AZ.USA.NOAM", true), ["WW", "NOAM", "USA", "#AZ", "N7LEM"]);
        assert_eq!(
            elements("N7LEM.#AZ.USA", true),
            ["WW", "NOAM", "USA", "#AZ", "N7LEM"],
            "the country's continent in the same form"
        );
        assert_eq!(
            Address::of_route("USA.NA", true).unwrap().elements(),
            ["WW", "NOAM", "USA"],
            "a route says its continent that way too"
        );
    }

    #[test]
    #[ignore = "usrv-e5w.6.1"]
    fn an_address_no_table_knows_is_a_local_distribution_list() {
        let local = Address::of_message("#DEUTSCH", false).unwrap();
        assert_eq!(local.elements(), ["#DEUTSCH"]);
        assert_eq!(local.at_bbs(), "#DEUTSCH");
        assert!(local.is_local());

        let known = Address::of_message("VK2DOT.NSW.AUS", false).unwrap();
        assert_eq!(known.at_bbs(), "VK2DOT");
        assert!(!known.is_local());
    }

    #[test]
    #[ignore = "usrv-e5w.6.1"]
    fn an_address_covers_what_is_under_it() {
        let europe = route("EU");
        let britain = route("GBR.EU");
        let box_23 = route("#23.GBR.EU");
        let germany = route("DEU.EU");

        assert!(europe.covers(&box_23), "a box in Britain is in Europe");
        assert!(europe.covers(&britain));
        assert!(britain.covers(&box_23));
        assert!(europe.covers(&europe), "an area holds itself");
        assert!(!britain.covers(&europe), "Europe is not in Britain");
        assert!(!germany.covers(&britain));
        assert!(!britain.covers(&germany));

        let list = Address::of_message("#DEUTSCH", false).unwrap();
        assert!(!europe.covers(&list), "a local list says nowhere it is, so no area holds it");
    }

    #[test]
    #[ignore = "usrv-e5w.6.1"]
    fn a_route_is_read_under_the_world_however_it_is_written() {
        assert_eq!(route("GBR.EU").elements(), ["WW", "EU", "GBR"]);
        assert_eq!(route("EU").elements(), ["WW", "EU"]);
        assert_eq!(
            route("GBR.EU.WW").elements(),
            ["WW", "EU", "GBR"],
            "a route that says the world says it once"
        );
        assert_eq!(route("ww").elements(), ["WW"]);
        assert_eq!(route(" GBR . EU ").elements(), ["WW", "EU", "GBR"]);
        assert_eq!(Address::of_route("", false), None);
    }
}
