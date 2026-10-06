// SPDX-License-Identifier: ISC

pub(crate) struct Continent {
    pub four: &'static str,
    pub two: &'static str,
}

pub(crate) static CONTINENTS: &[Continent] = &[
    Continent { four: "EURO", two: "EU" },
    Continent { four: "MEDR", two: "EU" },
    Continent { four: "ASIA", two: "AS" },
    Continent { four: "INDI", two: "AS" },
    Continent { four: "MDLE", two: "AS" },
    Continent { four: "SEAS", two: "AS" },
    Continent { four: "NOAM", two: "NA" },
    Continent { four: "CEAM", two: "NA" },
    Continent { four: "CARB", two: "NA" },
    Continent { four: "SOAM", two: "SA" },
    Continent { four: "AUNZ", two: "OC" },
    Continent { four: "EPAC", two: "OC" },
    Continent { four: "NPAC", two: "OC" },
    Continent { four: "SPAC", two: "OC" },
    Continent { four: "WPAC", two: "OC" },
    Continent { four: "ANTR", two: "OC" },
    Continent { four: "NAFR", two: "AF" },
    Continent { four: "CAFR", two: "AF" },
    Continent { four: "SAFR", two: "AF" },
    Continent { four: "MARS", two: "MARS" },
];

pub(crate) fn continent_of(alpha3: &str) -> Option<&'static str> {
    use keshvar::{Alpha3, Continent};
    let country = Alpha3::try_from(alpha3).ok()?.to_country();
    Some(match country.continent() {
        Continent::Europe => "EU",
        Continent::Asia => "AS",
        Continent::Africa => "AF",
        Continent::NorthAmerica => "NA",
        Continent::SouthAmerica => "SA",
        Continent::Australia | Continent::Antarctica => "OC",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_country_names_the_continent_it_is_in() {
        for (country, continent) in [
            ("GBR", "EU"),
            ("DEU", "EU"),
            ("USA", "NA"),
            ("MEX", "NA"),
            ("AUS", "OC"),
            ("NZL", "OC"),
            ("FJI", "OC"),
            ("JPN", "AS"),
            ("ZAF", "AF"),
            ("EGY", "AF"),
        ] {
            assert_eq!(continent_of(country), Some(continent), "{country}");
        }
    }

    #[test]
    fn the_countries_linbpq_puts_in_the_wrong_place_are_in_the_right_one() {
        assert_eq!(continent_of("COL"), Some("SA"), "Colombia is in South America");
        assert_eq!(continent_of("BGD"), Some("AS"), "Bangladesh is in Asia");
        assert_eq!(continent_of("LKA"), Some("AS"), "Sri Lanka is in Asia");
        assert_eq!(continent_of("COM"), Some("AF"), "the Comoros are in Africa");
    }

    #[test]
    fn what_is_no_country_names_no_continent() {
        assert_eq!(continent_of("ZZZ"), None);
        assert_eq!(continent_of(""), None);
        assert_eq!(continent_of("GB"), None);
    }

    #[test]
    fn every_continent_code_is_one_of_the_ones_a_country_names() {
        for continent in CONTINENTS {
            assert_eq!(continent.four.len(), 4, "{}", continent.four);
            assert!(continent.two.len() == 2 || continent.two == "MARS", "{}", continent.two);
        }
        for two in ["EU", "AS", "AF", "NA", "SA", "OC"] {
            assert!(CONTINENTS.iter().any(|c| c.two == two), "{two}");
        }
    }
}
