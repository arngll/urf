// SPDX-License-Identifier: ISC

//! Hierarchical addresses: the areas an @BBS names, widest first.
//!
//! Design: [mail-routing](/docs/messagesd/design/mail-routing.md)

use bstr::{BStr, BString, ByteSlice};
use urf::packet::wire::Malformed;
use urf::station;

use crate::message::{self, Word};
use crate::octets;

pub(crate) mod tables;

const WORLD: &str = "WW";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Continents {
    #[default]
    TwoLetter,
    /// Use 4-character continent codes in hierarchical address routing.
    FourLetter,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    elements: Vec<BString>,
    local: bool,
}

enum Names {
    World,
    Continent(String),
    Country(String),
    List,
}

fn names(area: &BStr, continents: Continents) -> Names {
    let Ok(area) = area.to_str() else { return Names::List };
    if area == WORLD || area == "WWW" {
        return Names::World;
    }
    if let Some(continent) = continent_named(area, continents) {
        return Names::Continent(continent);
    }
    match tables::continent_of(area).and_then(|two| continent_named(two, continents)) {
        Some(continent) => Names::Country(continent),
        None => Names::List,
    }
}

fn continent_named(area: &str, continents: Continents) -> Option<String> {
    tables::CONTINENTS.iter().find(|continent| continent.four == area || continent.two == area).map(
        |continent| {
            match continents {
                Continents::TwoLetter => continent.two,
                Continents::FourLetter => continent.four,
            }
            .to_owned()
        },
    )
}

fn areas(text: &[u8]) -> Vec<BString> {
    text.split_str(".")
        .map(|area| BString::from(area.trim_ascii().to_ascii_uppercase()))
        .filter(|area| !area.is_empty())
        .collect()
}

impl Address {
    pub fn world() -> Self {
        Self { elements: vec![WORLD.into()], local: false }
    }

    pub fn of_message(at: impl AsRef<[u8]>, continents: Continents) -> Option<Self> {
        let mut said = areas(at.as_ref());
        let last = said.pop()?;
        let (widest, local) = match names(last.as_bstr(), continents) {
            Names::World => (Vec::new(), false),
            Names::Continent(continent) => (vec![continent.into()], false),
            Names::Country(continent) => (vec![continent.into(), last], false),
            Names::List => (vec![last], true),
        };
        Some(Self::of(said, widest, local))
    }

    pub fn of_route(text: impl AsRef<[u8]>, continents: Continents) -> Option<Self> {
        let mut said = areas(text.as_ref());
        let last = said.pop()?;
        let widest = match names(last.as_bstr(), continents) {
            Names::World => Vec::new(),
            Names::Continent(continent) => vec![continent.into()],
            Names::Country(continent) => vec![continent.into(), last],
            Names::List => vec![last],
        };
        Some(Self::of(said, widest, false))
    }

    fn of(said: Vec<BString>, widest: Vec<BString>, local: bool) -> Self {
        let mut elements = Vec::with_capacity(said.len() + widest.len() + 1);
        if !local {
            elements.push(WORLD.into());
        }
        elements.extend(widest);
        elements.extend(said.into_iter().rev());
        Self { elements, local }
    }

    pub fn elements(&self) -> &[BString] {
        &self.elements
    }

    pub fn at_bbs(&self) -> &BStr {
        self.elements.last().map(|bbs| bbs.as_bstr()).unwrap_or_default()
    }

    pub fn is_local(&self) -> bool {
        self.local
    }

    pub fn covers(&self, other: &Self) -> bool {
        self.elements.len() <= other.elements.len()
            && self.elements.iter().zip(&other.elements).all(|(ours, theirs)| ours == theirs)
    }
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let areas = self.elements.iter().skip(usize::from(!self.local)).rev();
        for (n, area) in areas.enumerate() {
            if n > 0 {
                f.write_str(".")?;
            }
            write!(f, "{area}")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bbs(message::At);

impl Bbs {
    pub fn new(text: impl AsRef<[u8]>) -> Option<Self> {
        let at = message::At::new(text)?;
        let mut areas = at.split(|octet| *octet == b'.');
        let bbs = areas.next()?;
        let widest = areas.next_back()?;
        octets::parse::<station::Callsign>(bbs)?;
        if areas.any(<[u8]>::is_empty) {
            return None;
        }
        match names(widest.as_bstr(), Continents::default()) {
            Names::Continent(_) | Names::Country(_) => Some(Self(at)),
            Names::World | Names::List => None,
        }
    }

    pub fn from_wire(field: &str, text: impl AsRef<[u8]>) -> Result<Self, Malformed> {
        let text = BStr::new(text.as_ref());
        Self::new(text)
            .ok_or_else(|| Malformed::new(field, format!("{text:?} is not a hierarchical address")))
    }

    pub fn as_at(&self) -> &message::At {
        &self.0
    }

    pub fn as_bstr(&self) -> &BStr {
        self.0.as_bstr()
    }
}

impl std::ops::Deref for Bbs {
    type Target = BStr;

    fn deref(&self) -> &BStr {
        self.as_bstr()
    }
}

impl From<Bbs> for message::At {
    fn from(bbs: Bbs) -> Self {
        bbs.0
    }
}

impl Word for Bbs {
    fn new(text: &[u8]) -> Option<Self> {
        Self::new(text)
    }

    fn as_bstr(&self) -> &BStr {
        Self::as_bstr(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elements(at: &str, continents: Continents) -> Vec<BString> {
        Address::of_message(at, continents).unwrap().elements().to_vec()
    }

    fn route(text: &str) -> Address {
        Address::of_route(text, Continents::TwoLetter).unwrap()
    }

    #[test]
    fn an_address_that_names_a_country_or_a_continent_reaches_the_world() {
        assert_eq!(
            elements("VK2DOT.NSW.AUS", Continents::TwoLetter),
            ["WW", "OC", "AUS", "NSW", "VK2DOT"],
            "AUS is a country, and its continent and the world complete it"
        );
        assert_eq!(
            elements("VK2DOT.NSW.AUS.OC", Continents::TwoLetter),
            ["WW", "OC", "AUS", "NSW", "VK2DOT"],
            "the same address, said in full but for the world"
        );
        assert_eq!(elements("GBR", Continents::TwoLetter), ["WW", "EU", "GBR"]);
        assert_eq!(elements("WW", Continents::TwoLetter), ["WW"]);
        assert_eq!(
            elements("ALL.WWW", Continents::TwoLetter),
            ["WW", "ALL"],
            "WWW is the world by another name"
        );
        assert_eq!(Address::of_message("", Continents::TwoLetter), None, "no BBS is no address");
    }

    #[test]
    fn a_continent_is_said_the_way_the_operator_asks() {
        assert_eq!(
            elements("N7LEM.#AZ.USA.NOAM", Continents::TwoLetter),
            ["WW", "NA", "USA", "#AZ", "N7LEM"]
        );
        assert_eq!(
            elements("N7LEM.#AZ.USA.NOAM", Continents::FourLetter),
            ["WW", "NOAM", "USA", "#AZ", "N7LEM"]
        );
        assert_eq!(
            elements("N7LEM.#AZ.USA", Continents::FourLetter),
            ["WW", "NOAM", "USA", "#AZ", "N7LEM"],
            "the country's continent in the same form"
        );
        assert_eq!(
            Address::of_route("USA.NA", Continents::FourLetter).unwrap().elements(),
            ["WW", "NOAM", "USA"],
            "a route says its continent that way too"
        );
    }

    #[test]
    fn an_address_no_table_knows_is_a_local_distribution_list() {
        let local = Address::of_message("#DEUTSCH", Continents::TwoLetter).unwrap();
        assert_eq!(local.elements(), ["#DEUTSCH"]);
        assert_eq!(local.at_bbs(), "#DEUTSCH");
        assert!(local.is_local());

        let known = Address::of_message("VK2DOT.NSW.AUS", Continents::TwoLetter).unwrap();
        assert_eq!(known.at_bbs(), "VK2DOT");
        assert!(!known.is_local());
    }

    #[test]
    fn an_area_in_octets_that_are_not_utf_8_is_under_the_areas_beside_it() {
        let munich = Address::of_message(b"m\xDCnchen.DEU.EU", Continents::TwoLetter).unwrap();
        assert_eq!(munich.elements(), [&b"WW"[..], b"EU", b"DEU", b"M\xDCNCHEN"]);
        assert_eq!(munich.at_bbs(), b"M\xDCNCHEN");
        assert!(route("DEU.EU").covers(&munich));

        let list = Address::of_message(b"#\xD6STERREICH", Continents::TwoLetter).unwrap();
        assert!(list.is_local());
    }

    #[test]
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

        let list = Address::of_message("#DEUTSCH", Continents::TwoLetter).unwrap();
        assert!(!europe.covers(&list), "a local list says nowhere it is, so no area holds it");
    }

    #[test]
    fn an_address_is_written_most_specific_first_without_the_world() {
        assert_eq!(route("AB8PA.MI.USA.NA").to_string(), "AB8PA.MI.USA.NA");
        assert_eq!(
            Address::of_route("AB8PA.MI.USA", Continents::FourLetter).unwrap().to_string(),
            "AB8PA.MI.USA.NOAM"
        );
        assert_eq!(route("WW").to_string(), "");
    }

    #[test]
    fn a_route_is_read_under_the_world_however_it_is_written() {
        assert_eq!(route("GBR.EU").elements(), ["WW", "EU", "GBR"]);
        assert_eq!(route("EU").elements(), ["WW", "EU"]);
        assert_eq!(
            route("GBR").elements(),
            ["WW", "EU", "GBR"],
            "a route that names a country names its continent too"
        );
        assert_eq!(
            route("GBR.EU.WW").elements(),
            ["WW", "EU", "GBR"],
            "a route that says the world says it once"
        );
        assert_eq!(route("ww").elements(), ["WW"]);
        assert_eq!(route(" GBR . EU ").elements(), ["WW", "EU", "GBR"]);
        assert_eq!(Address::of_route("", Continents::TwoLetter), None);
    }

    #[test]
    fn the_address_of_a_bbs_is_its_callsign_its_areas_and_a_country_or_a_continent() {
        for text in [
            "KZ2X.#EMA.MA.USA.NOAM",
            "KZ2X.#EMA.MA.USA",
            "VK2RZA.NSW.AUS.OC",
            "GB7XYZ.#23.GBR.EURO",
            "KZ2X.EU",
        ] {
            assert_eq!(Bbs::new(text).unwrap().as_bstr(), text);
        }
        assert_eq!(Bbs::new("kz2x.#ema.ma.usa.noam").unwrap().as_bstr(), "KZ2X.#EMA.MA.USA.NOAM");
        let munich = b"DB0FOO.M\xDCNCHEN.DEU.EU";
        assert_eq!(Bbs::new(munich).unwrap().as_bstr(), &munich[..]);
    }

    #[test]
    fn what_does_not_say_where_a_bbs_is_is_not_its_address() {
        for text in [
            "",
            "KZ2X",
            "USA",
            "KZ2X.AMPR.ORG",
            "KZ2X.#EMA",
            "KZ2X.WW",
            "#EMA.MA.USA.NOAM",
            "KZ2X-7.#EMA.MA.USA.NOAM",
            "KZ2X..USA.NOAM",
            ".USA.NOAM",
            "KZ2X.USA.",
            "KZ2X.#EMA MA.USA.NOAM",
        ] {
            assert_eq!(Bbs::new(text), None, "{text}");
        }
    }

    #[test]
    fn a_field_that_is_not_the_address_of_a_bbs_is_refused_with_its_name() {
        assert_eq!(
            Bbs::from_wire("hier", "KZ2X.AMPR.ORG").unwrap_err().to_string(),
            "hier: \"KZ2X.AMPR.ORG\" is not a hierarchical address"
        );
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        fn area() -> impl Strategy<Value = String> {
            prop::sample::select(vec![
                "WW", "WWW", "ww", "EU", "EURO", "MEDR", "NA", "NOAM", "noam", "OC", "AUNZ", "AS",
                "MARS", "GBR", "gbr", "USA", "DEU", "AUS", "FRA", "JPN", "#AZ", "#23", "NSW", "MI",
                "VK2DOT", "N7LEM", "GB7XYZ", "#DEUTSCH", "ALL", " EU ",
            ])
            .prop_map(str::to_owned)
        }

        fn text() -> impl Strategy<Value = String> {
            prop::collection::vec(area(), 1..6).prop_map(|areas| areas.join("."))
        }

        fn continents() -> impl Strategy<Value = Continents> {
            prop::sample::select(vec![Continents::TwoLetter, Continents::FourLetter])
        }

        fn address() -> impl Strategy<Value = Address> {
            (text(), continents(), any::<bool>()).prop_map(|(text, continents, route)| {
                if route {
                    Address::of_route(text, continents)
                } else {
                    Address::of_message(text, continents)
                }
                .expect("a nonempty area is an address")
            })
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn any_octets_are_the_address_of_a_bbs_or_are_refused(
                text in prop::collection::vec(any::<u8>(), 0..40),
            ) {
                let _ = Bbs::new(text);
            }

            #[test]
            fn the_address_of_a_bbs_reads_back_and_is_under_its_country(
                call in "[KNW][0-9][A-Z]{1,3}",
                areas in prop::collection::vec("#?[A-Z]{2,4}", 0..4),
            ) {
                let text = [vec![call.clone()], areas, vec!["USA".to_owned()]].concat().join(".");
                let bbs = Bbs::new(&text).unwrap();
                prop_assert_eq!(bbs.as_bstr(), text.as_str());
                prop_assert_eq!(Bbs::new(bbs.as_bstr()), Some(bbs.clone()));
                let address = Address::of_message(bbs.as_bstr(), Continents::TwoLetter).unwrap();
                prop_assert_eq!(address.at_bbs(), call.as_str());
                prop_assert!(route("USA.NA").covers(&address));
            }

            #[test]
            fn an_address_covers_itself(a in address()) {
                prop_assert!(a.covers(&a));
            }

            #[test]
            fn covering_is_transitive(a in address(), b in address(), c in address()) {
                if a.covers(&b) && b.covers(&c) {
                    prop_assert!(a.covers(&c), "{a:?} covers {b:?} covers {c:?}");
                }
            }

            #[test]
            fn an_area_narrowed_twice_is_under_where_it_began(
                wide in text(),
                middle in text(),
                narrow in text(),
                continents in continents(),
                route in any::<bool>(),
            ) {
                let read = |text: &str| {
                    if route {
                        Address::of_route(text, continents)
                    } else {
                        Address::of_message(text, continents)
                    }
                    .expect("a nonempty area is an address")
                };
                let b = format!("{middle}.{wide}");
                let c = format!("{narrow}.{b}");
                let (a, b, c) = (read(&wide), read(&b), read(&c));
                prop_assert!(a.covers(&b) && b.covers(&c), "{a:?} {b:?} {c:?}");
                prop_assert!(a.covers(&c), "{a:?} covers {b:?} covers {c:?}");
            }

            #[test]
            fn distinct_routes_never_cover_each_other(a in address(), b in address()) {
                if a != b {
                    prop_assert!(!(a.covers(&b) && b.covers(&a)), "{a:?} and {b:?}");
                }
            }

            #[test]
            fn the_world_covers_every_area_but_a_local_list(a in address()) {
                prop_assert_eq!(Address::world().covers(&a), !a.is_local(), "{:?}", a);
            }
        }
    }
}
