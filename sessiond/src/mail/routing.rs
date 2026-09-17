// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Message routing engine — determines which forward remotes should receive each message.
//!
//! Uses hierarchical addressing, TO/AT matching, and remote configuration
//! to produce a list of remote station identifiers for each message.

use crate::types::config::ForwardRemoteConfig;
use crate::types::{message, station};

use crate::mail::ha::Address;
use crate::store::{profile, wp};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub local: String,
    pub bbsha: String,
    pub four_char_cont: bool,
    pub send_p_to_multiple: bool,
}

struct Partner {
    id: station::Id,
    to_calls: Vec<String>,
    at_calls: Vec<String>,
    wildcards: Vec<String>,
    bulletin_routes: Vec<Address>,
    personal_routes: Vec<Address>,
    home: Address,
    personal_only: bool,
}

impl Partner {
    fn of(config: &ForwardRemoteConfig, settings: &Settings) -> Option<Self> {
        let four_char_cont = settings.four_char_cont;
        let route = |text: &String| Address::of_route(text, four_char_cont);
        let id = config.id.clone()?;
        if id.to_string().eq_ignore_ascii_case(&settings.local) {
            return None;
        }
        Some(Self {
            id,
            to_calls: config.to_calls.iter().map(|c| c.to_ascii_uppercase()).collect(),
            at_calls: config
                .at_calls
                .iter()
                .filter(|c| !c.contains('*'))
                .map(|c| c.to_ascii_uppercase())
                .collect(),
            wildcards: config
                .at_calls
                .iter()
                .filter_map(|c| c.split_once('*'))
                .map(|(before, _)| before.to_ascii_uppercase())
                .collect(),
            bulletin_routes: config.ha_patterns.iter().filter_map(route).collect(),
            personal_routes: if config.ha_patterns_personal.is_empty() {
                config.ha_patterns.iter().filter_map(route).collect()
            } else {
                config.ha_patterns_personal.iter().filter_map(route).collect()
            },
            home: Address::of_route(&config.bbsha, four_char_cont).unwrap_or_else(Address::world),
            personal_only: config.personal_only,
        })
    }

    fn named(&self, at_bbs: &str) -> bool {
        !at_bbs.is_empty()
            && (self.id.to_string() == at_bbs || self.at_calls.iter().any(|c| c == at_bbs))
    }
}

pub struct Routes {
    partners: Vec<Partner>,
    home: Address,
    four_char_cont: bool,
    send_p_to_multiple: bool,
}

impl Routes {
    pub fn new(partners: &[ForwardRemoteConfig], settings: Settings) -> Self {
        Self {
            partners: partners.iter().filter_map(|p| Partner::of(p, &settings)).collect(),
            home: Address::of_route(&settings.bbsha, settings.four_char_cont)
                .unwrap_or_else(Address::world),
            four_char_cont: settings.four_char_cont,
            send_p_to_multiple: settings.send_p_to_multiple,
        }
    }

    pub fn for_message(
        &self,
        msg: &message::Header,
        wp: Option<&dyn wp::Store>,
        profiles: Option<&dyn profile::Store>,
    ) -> Vec<station::Id> {
        let at = Address::of_message(&msg.at, self.four_char_cont);
        if msg.msg_type == message::Type::Bulletin {
            return if self.floods(at.as_ref()) {
                self.flood(msg, at.as_ref())
            } else {
                self.direct(msg, at.as_ref(), false)
            };
        }
        let taken = self.direct(msg, at.as_ref(), true);
        if !taken.is_empty() || !msg.at.is_empty() {
            return taken;
        }
        for home in [
            profiles.and_then(|p| p.lookup_homebbs(&msg.to).ok().flatten()),
            wp.and_then(|w| w.lookup_homebbs(&msg.to).ok().flatten()),
        ]
        .into_iter()
        .flatten()
        {
            let at = Address::of_message(&home.to_string(), self.four_char_cont);
            let mut said = msg.clone();
            said.at = home.to_string();
            let taken = self.direct(&said, at.as_ref(), true);
            if !taken.is_empty() {
                return taken;
            }
        }
        Vec::new()
    }

    fn floods(&self, at: Option<&Address>) -> bool {
        match at {
            None => true,
            Some(area) if area.is_local() => true,
            Some(area) => area.covers(&self.home),
        }
    }

    fn flood(&self, msg: &message::Header, at: Option<&Address>) -> Vec<station::Id> {
        let to = msg.to.to_ascii_uppercase();
        let at_bbs = at.map_or("", Address::at_bbs);
        let mut taken = Vec::new();
        for partner in self.partners.iter().filter(|p| !p.personal_only) {
            if partner.to_calls.iter().any(|c| c == &to) || partner.named(at_bbs) {
                taken.push(partner.id.clone());
                continue;
            }
            let Some(area) = at else {
                continue;
            };
            if area.covers(&partner.home)
                && partner.bulletin_routes.iter().any(|route| route.covers(area))
            {
                taken.push(partner.id.clone());
            }
        }
        if taken.is_empty() { self.wildcarded(at_bbs, false) } else { taken }
    }

    fn direct(
        &self,
        msg: &message::Header,
        at: Option<&Address>,
        personal: bool,
    ) -> Vec<station::Id> {
        let to = msg.to.to_ascii_uppercase();
        let at_bbs = at.map_or("", Address::at_bbs);
        let many = personal && self.send_p_to_multiple;
        let taking = || self.partners.iter().filter(|p| personal || !p.personal_only);

        let mut named: Vec<station::Id> = Vec::new();
        for partner in taking() {
            if partner.to_calls.iter().any(|c| c == &to) {
                named.push(partner.id.clone());
                if !many {
                    break;
                }
            }
        }
        if !named.is_empty() {
            return named;
        }

        for partner in taking() {
            if partner.named(at_bbs) {
                named.push(partner.id.clone());
                if !many {
                    break;
                }
            }
        }
        if !named.is_empty() {
            return named;
        }

        let Some(area) = at else {
            return Vec::new();
        };
        let mut best = 0;
        for partner in taking() {
            let Some(depth) = partner
                .personal_routes
                .iter()
                .filter(|route| route.covers(area))
                .map(|route| route.elements().len())
                .max()
            else {
                continue;
            };
            if depth > best {
                best = depth;
                named = vec![partner.id.clone()];
            } else if depth == best && many {
                named.push(partner.id.clone());
            }
        }
        if !named.is_empty() {
            return named;
        }

        self.wildcarded(at_bbs, personal)
    }

    fn wildcarded(&self, at_bbs: &str, personal: bool) -> Vec<station::Id> {
        if at_bbs.is_empty() {
            return Vec::new();
        }
        let mut best: Option<(usize, station::Id)> = None;
        for partner in self.partners.iter().filter(|p| personal || !p.personal_only) {
            for prefix in partner.wildcards.iter().filter(|w| at_bbs.starts_with(w.as_str())) {
                if best.as_ref().is_none_or(|(so_far, _)| prefix.len() > *so_far) {
                    best = Some((prefix.len(), partner.id.clone()));
                }
            }
        }
        best.map(|(_, id)| vec![id]).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::profile::Store as _;
    use crate::store::wp::Store as _;
    use crate::types::message;
    use crate::types::station;
    use jiff::Timestamp;

    fn make_header(msg_type: message::Type, from: &str, to: &str, at: &str) -> message::Header {
        message::Header {
            id: message::Id(1),
            msg_type,
            from: from.into(),
            to: to.into(),
            at: at.into(),
            bid: String::new(),
            subject: "Test".into(),
            body_length: 10,
            created: Timestamp::UNIX_EPOCH,
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed: false,
            held: false,
            delivered: false,
        }
    }

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn make_partner(call: &str) -> ForwardRemoteConfig {
        ForwardRemoteConfig { id: Some(station::Id::parse(call).unwrap()), ..Default::default() }
    }

    // --- WP routing fallback tests ---

    fn make_wp_store(dir: &tempfile::TempDir, enabled: bool) -> crate::store::wp::Handle {
        crate::store::wp::Handle::open(&dir.path().join("wp.db"), enabled).unwrap()
    }

    #[test]
    fn wp_lookup_fills_empty_at() {
        use crate::types::wp;
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let wp = make_wp_store(&dir, true);

        // Add WP record for N7LEM → home BBS is W1AW
        wp.update(
            "N7LEM",
            wp::Type::User,
            &wp::UpdateInfo { homebbs: Some("W1AW".into()), ..Default::default() },
            1000,
        )
        .unwrap();

        // Partner that routes to W1AW via AT match
        let mut p = make_partner("RELAY");
        p.at_calls = vec!["W1AW".into()];

        // Message to N7LEM with no AT — should find W1AW via WP
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = Routes::new(&[p], Settings::default()).for_message(&msg, Some(&wp), None);
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[test]
    fn wp_lookup_not_used_when_at_present() {
        use crate::types::wp;
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let wp = make_wp_store(&dir, true);
        wp.update(
            "N7LEM",
            wp::Type::User,
            &wp::UpdateInfo { homebbs: Some("W1AW".into()), ..Default::default() },
            1000,
        )
        .unwrap();

        let mut p = make_partner("RELAY");
        p.at_calls = vec!["VK2RZ".into()];

        // Message with AT already set — WP not consulted
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "VK2RZ");
        let result = Routes::new(&[p], Settings::default()).for_message(&msg, Some(&wp), None);
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[test]
    fn wp_lookup_no_record_returns_empty() {
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let wp = make_wp_store(&dir, true);

        let mut p = make_partner("RELAY");
        p.at_calls = vec!["W1AW".into()];

        // Message to unknown call — WP has no record
        let msg = make_header(message::Type::Personal, "VK2DOT", "UNKNOWN", "");
        let result = Routes::new(&[p], Settings::default()).for_message(&msg, Some(&wp), None);
        assert!(result.is_empty());
    }

    #[test]
    fn wp_lookup_with_ha_patterns() {
        use crate::types::wp;
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let wp = make_wp_store(&dir, true);
        wp.update(
            "N7LEM",
            wp::Type::User,
            &wp::UpdateInfo { homebbs: Some("W1AW.NOAM.USA".into()), ..Default::default() },
            1000,
        )
        .unwrap();

        let mut p = make_partner("RELAY");
        p.ha_patterns = vec!["USA".into()];

        // Message to N7LEM with no AT — WP gives "W1AW.NOAM.USA", matches HA pattern "USA"
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = Routes::new(&[p], Settings::default()).for_message(&msg, Some(&wp), None);
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[test]
    fn wp_lookup_traffic_routes_like_personal() {
        use crate::types::wp;
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let wp = make_wp_store(&dir, true);
        wp.update(
            "N7LEM",
            wp::Type::User,
            &wp::UpdateInfo { homebbs: Some("W1AW".into()), ..Default::default() },
            1000,
        )
        .unwrap();

        let mut p = make_partner("RELAY");
        p.at_calls = vec!["W1AW".into()];

        let msg = make_header(message::Type::Traffic, "VK2DOT", "N7LEM", "");
        let result = Routes::new(&[p], Settings::default()).for_message(&msg, Some(&wp), None);
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[test]
    fn wp_none_has_no_effect() {
        let mut p = make_partner("RELAY");
        p.at_calls = vec!["W1AW".into()];

        // No WP, no AT — can't route
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = Routes::new(&[p], Settings::default()).for_message(&msg, None, None);
        assert!(result.is_empty());
    }

    // --- Profile HomeBBS routing tests ---

    fn make_profile_store(dir: &tempfile::TempDir) -> crate::store::profile::Handle {
        crate::store::profile::Handle::open(&dir.path().join("profiles.db")).unwrap()
    }

    #[test]
    fn profile_homebbs_fills_empty_at() {
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let profiles = make_profile_store(&dir);
        let mut p = profiles.get_or_create("N7LEM", Timestamp::from_second(1000).unwrap()).unwrap();
        p.homebbs = "W1AW".into();
        profiles.put(p).unwrap();

        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["W1AW".into()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result =
            Routes::new(&[partner], Settings::default()).for_message(&msg, None, Some(&profiles));
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[test]
    fn profile_homebbs_takes_priority_over_wp() {
        use crate::types::wp;
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();

        // Profile says N7LEM's home BBS is "PROFILE_BBS"
        let profiles = make_profile_store(&dir);
        let mut p = profiles.get_or_create("N7LEM", Timestamp::from_second(1000).unwrap()).unwrap();
        p.homebbs = "PROFILE_BBS".into();
        profiles.put(p).unwrap();

        // WP says N7LEM's home BBS is "WP_BBS"
        let wp = make_wp_store(&dir, true);
        wp.update(
            "N7LEM",
            wp::Type::User,
            &wp::UpdateInfo { homebbs: Some("WP_BBS".into()), ..Default::default() },
            1000,
        )
        .unwrap();

        // Partner routes to PROFILE_BBS
        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["PROFILE_BBS".into()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = Routes::new(&[partner], Settings::default()).for_message(
            &msg,
            Some(&wp),
            Some(&profiles),
        );
        assert_eq!(result, vec![id("RELAY")]); // Profile HB used, not WP
    }

    #[test]
    fn profile_homebbs_falls_back_to_wp() {
        use crate::types::wp;
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();

        // Profile exists but no homebbs set
        let profiles = make_profile_store(&dir);
        profiles.get_or_create("N7LEM", Timestamp::from_second(1000).unwrap()).unwrap();

        // WP has a homebbs
        let wp = make_wp_store(&dir, true);
        wp.update(
            "N7LEM",
            wp::Type::User,
            &wp::UpdateInfo { homebbs: Some("WP_BBS".into()), ..Default::default() },
            1000,
        )
        .unwrap();

        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["WP_BBS".into()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = Routes::new(&[partner], Settings::default()).for_message(
            &msg,
            Some(&wp),
            Some(&profiles),
        );
        assert_eq!(result, vec![id("RELAY")]); // WP fallback works
    }

    #[test]
    fn no_homebbs_leaves_routing_unchanged() {
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let profiles = make_profile_store(&dir);

        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["W1AW".into()];

        // No profile, no WP — can't route
        let msg = make_header(message::Type::Personal, "VK2DOT", "UNKNOWN", "");
        let result =
            Routes::new(&[partner], Settings::default()).for_message(&msg, None, Some(&profiles));
        assert!(result.is_empty());
    }

    fn at_home(call: &str, bbsha: &str) -> ForwardRemoteConfig {
        ForwardRemoteConfig { bbsha: bbsha.into(), ..make_partner(call) }
    }

    fn here(bbsha: &str) -> Settings {
        Settings { bbsha: bbsha.into(), ..Settings::default() }
    }

    fn sent(routes: &Routes, msg: &message::Header) -> Vec<String> {
        routes.for_message(msg, None, None).iter().map(station::Id::to_string).collect()
    }

    fn bulletin(at: &str) -> message::Header {
        make_header(message::Type::Bulletin, "N7LEM", "ALL", at)
    }

    fn personal(to: &str, at: &str) -> message::Header {
        make_header(message::Type::Personal, "N7LEM", to, at)
    }

    #[test]
    fn a_bulletin_is_directed_until_it_reaches_our_area_and_then_floods() {
        let mut in_britain = at_home("G8BPQ", "G8BPQ.GBR.EU");
        in_britain.ha_patterns = vec!["EU".into()];
        let mut in_germany = at_home("DB0FOO", "DB0FOO.DEU.EU");
        in_germany.ha_patterns = vec!["EU".into()];
        in_germany.ha_patterns_personal = vec!["DEU.EU".into()];
        let mut also_german = at_home("DB0BAZ", "DB0BAZ.DEU.EU");
        also_german.ha_patterns = vec!["DEU.EU".into()];
        let partners = vec![in_britain, in_germany, also_german];

        // We are in Britain.  A bulletin to Europe has arrived, and
        // goes to everyone in Europe.
        let routes = Routes::new(&partners, here("W1AW.GBR.EU"));
        assert_eq!(sent(&routes, &bulletin("EU")), ["G8BPQ", "DB0FOO"]);

        // One to Germany has not arrived: it is directed by the routes
        // for a personal message, and only Germany has one.
        assert_eq!(sent(&routes, &bulletin("DEU.EU")), ["DB0FOO"]);

        // The same bulletin at a station in Germany has arrived, and
        // goes to every partner in Germany, routes for a personal
        // message or none.
        let routes = Routes::new(&partners, here("DB0BAR.DEU.EU"));
        assert_eq!(sent(&routes, &bulletin("DEU.EU")), ["DB0FOO", "DB0BAZ"]);
    }

    #[test]
    fn a_flood_reaches_a_partner_only_in_the_area_it_says_it_is_in() {
        let mut in_britain = at_home("G8BPQ", "G8BPQ.GBR.EU");
        in_britain.ha_patterns = vec!["WW".into()];
        let mut in_america = at_home("W1AW", "W1AW.CT.USA.NA");
        in_america.ha_patterns = vec!["WW".into()];
        let mut nowhere = make_partner("VK2DOT");
        nowhere.ha_patterns = vec!["WW".into()];
        let partners = vec![in_britain, in_america, nowhere];
        let routes = Routes::new(&partners, here("GB7XXX.GBR.EU"));

        assert_eq!(
            sent(&routes, &bulletin("EU")),
            ["G8BPQ"],
            "a bulletin for Europe is for the partners in Europe, and a \
             partner that says nowhere it is is in no part of it"
        );
        assert_eq!(
            sent(&routes, &bulletin("WW")),
            ["G8BPQ", "W1AW", "VK2DOT"],
            "what is for the whole world is for every partner in it"
        );
    }

    #[test]
    fn a_flooded_bulletin_needs_a_route_that_holds_the_whole_area() {
        let mut narrow = at_home("G8BPQ", "G8BPQ.GBR.EU");
        narrow.ha_patterns = vec!["GBR.EU".into()];
        let mut wide = at_home("GB7XXX", "GB7XXX.GBR.EU");
        wide.ha_patterns = vec!["EU".into()];
        let partners = vec![narrow, wide];
        let routes = Routes::new(&partners, here("GB7YYY.GBR.EU"));

        assert_eq!(
            sent(&routes, &bulletin("EU")),
            ["GB7XXX"],
            "a route for Britain does not hold a bulletin for Europe"
        );
        assert_eq!(sent(&routes, &bulletin("GBR.EU")), ["G8BPQ", "GB7XXX"]);
    }

    #[test]
    fn a_directed_message_goes_by_the_call_then_the_bbs_then_the_deepest_route() {
        let mut by_call = make_partner("G8BPQ");
        by_call.to_calls = vec!["N7LEM".into()];
        let mut by_bbs = make_partner("W1AW");
        by_bbs.at_calls = vec!["VK2DOT".into()];
        let mut shallow = make_partner("DB0FOO");
        shallow.ha_patterns_personal = vec!["OC".into()];
        let mut deep = make_partner("VK3XX");
        deep.ha_patterns_personal = vec!["AUS.OC".into()];
        let partners = vec![by_call, by_bbs, shallow, deep];
        let routes = Routes::new(&partners, here("W1AW.CT.USA.NA"));

        assert_eq!(
            sent(&routes, &personal("N7LEM", "VK2DOT.NSW.AUS")),
            ["G8BPQ"],
            "the call it is for comes first"
        );
        assert_eq!(
            sent(&routes, &personal("VK2ABC", "VK2DOT.NSW.AUS")),
            ["W1AW"],
            "then the BBS it is at"
        );
        assert_eq!(
            sent(&routes, &personal("VK2ABC", "VK5ZZZ.SA.AUS")),
            ["VK3XX"],
            "then the route that holds the most of its address"
        );
        assert_eq!(
            sent(&routes, &personal("VK2ABC", "ZL1ABC.NZL")),
            ["DB0FOO"],
            "New Zealand is in Oceania but not in Australia"
        );
        assert!(sent(&routes, &personal("VK2ABC", "W1XYZ.MA.USA")).is_empty());
    }

    #[test]
    fn a_personal_message_goes_to_every_deepest_route_when_the_operator_says_so() {
        let mut one = make_partner("VK3XX");
        one.ha_patterns_personal = vec!["AUS.OC".into()];
        let mut two = make_partner("VK5YY");
        two.ha_patterns_personal = vec!["AUS.OC".into()];
        let partners = vec![one, two];
        let msg = personal("VK2ABC", "VK2DOT.NSW.AUS");

        let routes = Routes::new(&partners, here("W1AW.CT.USA.NA"));
        assert_eq!(sent(&routes, &msg), ["VK3XX"], "the first of them");

        let routes =
            Routes::new(&partners, Settings { send_p_to_multiple: true, ..here("W1AW.CT.USA.NA") });
        assert_eq!(sent(&routes, &msg), ["VK3XX", "VK5YY"]);
    }

    #[test]
    fn a_wildcarded_bbs_is_the_last_word_and_the_longest_wins() {
        let mut short = make_partner("G8BPQ");
        short.at_calls = vec!["VK*".into()];
        let mut long = make_partner("VK3XX");
        long.at_calls = vec!["VK2*".into()];
        let partners = vec![short, long];
        let routes = Routes::new(&partners, here("W1AW.CT.USA.NA"));

        assert_eq!(sent(&routes, &personal("VK2ABC", "VK2DOT.NSW.AUS")), ["VK3XX"]);
        assert_eq!(sent(&routes, &personal("VK5ABC", "VK5ZZZ.SA.AUS")), ["G8BPQ"]);
        assert!(sent(&routes, &personal("W1XYZ", "W1AW.CT.USA")).is_empty());
        assert_eq!(
            sent(&routes, &bulletin("VK2DOT.NSW.AUS")),
            ["VK3XX"],
            "a bulletin no partner takes falls back the same way"
        );
    }

    #[test]
    fn a_bulletin_with_no_bbs_goes_only_where_a_call_says() {
        let mut named = make_partner("G8BPQ");
        named.to_calls = vec!["ALL".into()];
        let mut in_europe = at_home("DB0FOO", "DB0FOO.DEU.EU");
        in_europe.ha_patterns = vec!["WW".into()];
        let partners = vec![named, in_europe];
        let routes = Routes::new(&partners, here("GB7XXX.GBR.EU"));

        assert_eq!(
            sent(&routes, &bulletin("")),
            ["G8BPQ"],
            "an address the message does not have says nothing of where it goes"
        );
    }

    #[test]
    fn a_partner_that_takes_personal_messages_only_takes_no_bulletin() {
        let mut only = at_home("G8BPQ", "G8BPQ.GBR.EU");
        only.personal_only = true;
        only.ha_patterns = vec!["WW".into()];
        only.ha_patterns_personal = vec!["WW".into()];
        only.to_calls = vec!["ALL".into()];
        let partners = vec![only];
        let routes = Routes::new(&partners, here("GB7XXX.GBR.EU"));

        assert!(sent(&routes, &bulletin("EU")).is_empty());
        assert!(sent(&routes, &bulletin("DEU.EU")).is_empty());
        assert_eq!(sent(&routes, &personal("N7LEM", "W1AW.CT.USA")), ["G8BPQ"]);
    }
}
