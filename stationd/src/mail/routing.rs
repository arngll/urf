// SPDX-License-Identifier: ISC

//! Message routing: which partners a message is forwarded to.
//!
//! Design: [mail-routing](/docs/ubbnode/design/mail-routing.md)

use urf::config::AtCall;
use urf::config::ForwardRemoteConfig;
use urf::store::profile;
use urf::store::wp;
use urf::types::ha::Address;
use urf::types::ha::Continents;
use urf::types::message;
use urf::types::station;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub local: Option<station::Id>,
    pub hierarchical_address: Option<Address>,
    pub continents: Continents,
    pub forward_personal_to_many: bool,
}

struct Partner {
    id: station::Id,
    calls: Vec<message::Recipient>,
    bbss: Vec<message::At>,
    starts: Vec<String>,
    bulletin_routes: Vec<Address>,
    directed_routes: Vec<Address>,
    place: Address,
    takes_bulletins: bool,
}

struct Addressed<'a> {
    to: &'a message::Recipient,
    area: Option<&'a Address>,
    bbs: &'a str,
    kind: message::Type,
}

impl Addressed<'_> {
    fn is_bulletin(&self) -> bool {
        self.kind == message::Type::Bulletin
    }
}

impl Partner {
    fn of(config: &ForwardRemoteConfig, settings: &Settings) -> Option<Self> {
        if !config.enabled {
            return None;
        }
        let id = config.id;
        if settings.local.as_ref() == Some(&id) {
            return None;
        }
        let continents = settings.continents;
        let route = |text: &String| Address::of_route(text, continents);
        let bulletin_routes: Vec<Address> = config.ha_patterns.iter().filter_map(route).collect();
        let directed_routes: Vec<Address> = if config.ha_patterns_personal.is_empty() {
            bulletin_routes.clone()
        } else {
            config.ha_patterns_personal.iter().filter_map(route).collect()
        };
        Some(Self {
            id,
            calls: config.to_calls.clone(),
            bbss: config
                .at_calls
                .iter()
                .filter_map(|call| match call {
                    AtCall::Named(at) => Some(at.clone()),
                    AtCall::Prefix(_) => None,
                })
                .collect(),
            starts: config
                .at_calls
                .iter()
                .filter_map(|call| match call {
                    AtCall::Prefix(start) => Some(start.clone()),
                    AtCall::Named(_) => None,
                })
                .collect(),
            bulletin_routes,
            directed_routes,
            place: config.hierarchical_address.clone().unwrap_or_else(Address::world),
            takes_bulletins: !config.personal_only,
        })
    }

    fn wanted(&self, message: &Addressed<'_>) -> bool {
        self.takes_bulletins || !message.is_bulletin()
    }

    fn named_by(&self, message: &Addressed<'_>) -> bool {
        self.calls.contains(message.to) || self.keeps(message.bbs)
    }

    fn keeps(&self, bbs: &str) -> bool {
        !bbs.is_empty()
            && (self.id.operator().as_str().eq_ignore_ascii_case(bbs)
                || self.bbss.iter().any(|at| at.is_named(bbs)))
    }

    fn floods_to(&self, area: &Address) -> bool {
        area.covers(&self.place) && self.bulletin_routes.iter().any(|route| route.covers(area))
    }

    fn directs(&self, area: &Address) -> Option<usize> {
        self.directed_routes
            .iter()
            .filter(|route| route.covers(area))
            .map(|route| route.elements().len())
            .max()
    }

    fn starts_with(&self, bbs: &str) -> Option<usize> {
        self.starts.iter().filter(|start| bbs.starts_with(start.as_str())).map(String::len).max()
    }
}

pub trait History {
    fn best_partner(&self, dst: &str, among: &[station::Id]) -> Option<station::Id>;
}

pub struct Routes {
    partners: Vec<Partner>,
    here: Address,
    continents: Continents,
    to_every_best: bool,
}

impl Routes {
    pub fn new(partners: &[ForwardRemoteConfig], settings: &Settings) -> Self {
        Self {
            partners: partners.iter().filter_map(|p| Partner::of(p, settings)).collect(),
            here: settings.hierarchical_address.clone().unwrap_or_else(Address::world),
            continents: settings.continents,
            to_every_best: settings.forward_personal_to_many,
        }
    }

    pub fn for_message(
        &self,
        msg: &message::Header,
        wp: Option<&wp::Handle>,
        profiles: Option<&profile::Handle>,
        history: Option<&dyn History>,
    ) -> Vec<station::Id> {
        let message::Destination::Station { to, at } = &msg.dst else { return Vec::new() };
        let area = at.as_deref().and_then(|at| Address::of_message(at, self.continents));
        let taken = self.decide(msg.msg_type, to, area.as_ref(), history);
        if !taken.is_empty() || at.is_some() || msg.msg_type == message::Type::Bulletin {
            return taken;
        }
        let to_call = station::Callsign::of(to).ok();
        [
            to_call
                .as_ref()
                .and_then(|to| profiles.and_then(|p| p.lookup_homebbs(to).ok().flatten())),
            to_call.as_ref().and_then(|to| wp.and_then(|w| w.lookup_homebbs(to).ok().flatten())),
        ]
        .into_iter()
        .flatten()
        .find_map(|home| {
            let area = Address::of_message(&home, self.continents);
            let taken = self.decide(msg.msg_type, to, area.as_ref(), history);
            (!taken.is_empty()).then_some(taken)
        })
        .unwrap_or_default()
    }

    fn decide(
        &self,
        msg_type: message::Type,
        to: &message::Recipient,
        area: Option<&Address>,
        history: Option<&dyn History>,
    ) -> Vec<station::Id> {
        let message = Addressed { to, area, bbs: area.map_or("", Address::at_bbs), kind: msg_type };
        if self.floods(&message) {
            self.everyone_in_the_area(&message)
        } else {
            self.one_partner(&message, history)
        }
    }

    fn floods(&self, message: &Addressed<'_>) -> bool {
        message.is_bulletin()
            && match message.area {
                None => true,
                Some(area) => area.is_local() || area.covers(&self.here),
            }
    }

    fn everyone_in_the_area(&self, message: &Addressed<'_>) -> Vec<station::Id> {
        let taken: Vec<station::Id> = self
            .taking(message)
            .filter(|partner| {
                partner.named_by(message)
                    || message.area.is_some_and(|area| partner.floods_to(area))
            })
            .map(|partner| partner.id)
            .collect();
        if taken.is_empty() { self.by_the_start_of_the_bbs(message) } else { taken }
    }

    fn one_partner(
        &self,
        message: &Addressed<'_>,
        history: Option<&dyn History>,
    ) -> Vec<station::Id> {
        self.by_the_call(message, history)
            .or_else(|| self.by_the_bbs(message, history))
            .or_else(|| self.by_the_closest_route(message, history))
            .unwrap_or_else(|| self.by_the_start_of_the_bbs(message))
    }

    fn taking<'a>(&'a self, message: &'a Addressed<'a>) -> impl Iterator<Item = &'a Partner> {
        self.partners.iter().filter(move |partner| partner.wanted(message))
    }

    fn first_or_all(
        &self,
        found: Vec<station::Id>,
        message: &Addressed<'_>,
        history: Option<&dyn History>,
    ) -> Option<Vec<station::Id>> {
        let to_all = self.to_every_best && message.kind == message::Type::Personal;
        match (found.is_empty(), to_all) {
            (true, _) => None,
            (false, true) => Some(found),
            (false, false) => {
                let dst = if message.bbs.is_empty() { message.to.as_str() } else { message.bbs };
                let chosen = history
                    .and_then(|history| history.best_partner(dst, &found))
                    .unwrap_or_else(|| found[0]);
                Some(vec![chosen])
            }
        }
    }

    fn by_the_call(
        &self,
        message: &Addressed<'_>,
        history: Option<&dyn History>,
    ) -> Option<Vec<station::Id>> {
        let found = self
            .taking(message)
            .filter(|partner| partner.calls.contains(message.to))
            .map(|partner| partner.id)
            .collect();
        self.first_or_all(found, message, history)
    }

    fn by_the_bbs(
        &self,
        message: &Addressed<'_>,
        history: Option<&dyn History>,
    ) -> Option<Vec<station::Id>> {
        let found = self
            .taking(message)
            .filter(|partner| partner.keeps(message.bbs))
            .map(|partner| partner.id)
            .collect();
        self.first_or_all(found, message, history)
    }

    fn by_the_closest_route(
        &self,
        message: &Addressed<'_>,
        history: Option<&dyn History>,
    ) -> Option<Vec<station::Id>> {
        let area = message.area?;
        let mut closest: Vec<(usize, station::Id)> = self
            .taking(message)
            .filter_map(|partner| partner.directs(area).map(|depth| (depth, partner.id)))
            .collect();
        let best = closest.iter().map(|(depth, _)| *depth).max()?;
        closest.retain(|(depth, _)| *depth == best);
        let found = closest.into_iter().map(|(_, id)| id).collect();
        self.first_or_all(found, message, history)
    }

    fn by_the_start_of_the_bbs(&self, message: &Addressed<'_>) -> Vec<station::Id> {
        self.taking(message)
            .filter_map(|partner| {
                partner.starts_with(message.bbs).map(|length| (length, partner.id))
            })
            .reduce(|longest, next| if next.0 > longest.0 { next } else { longest })
            .map(|(_, id)| vec![id])
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;
    use urf::test_util::who;
    use urf::types::message;
    use urf::types::station;

    fn make_header(msg_type: message::Type, from: &str, to: &str, at: &str) -> message::Header {
        message::Header {
            dst: urf::test_util::station(to, at),
            body_length: 10,
            ..urf::test_util::header(1, msg_type, from, to, "Test", Timestamp::UNIX_EPOCH)
        }
    }

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn make_partner(call: &str) -> ForwardRemoteConfig {
        ForwardRemoteConfig::new(station::Id::parse(call).unwrap())
    }

    struct Prefers {
        partner: station::Id,
        asked: std::cell::RefCell<Vec<String>>,
    }

    impl History for Prefers {
        fn best_partner(&self, dst: &str, _among: &[station::Id]) -> Option<station::Id> {
            self.asked.borrow_mut().push(dst.to_owned());
            Some(self.partner)
        }
    }

    #[test]
    fn an_email_destination_goes_to_no_partner() {
        let partner = ForwardRemoteConfig {
            to_calls: vec!["USER".into()],
            at_calls: vec!["EXAMPLE.COM".parse().unwrap()],
            ..make_partner("N1AA")
        };
        let routes = Routes::new(&[partner], &Settings::default());
        let packet = make_header(message::Type::Personal, "N7LEM", "user", "example.com");
        let email = message::Header {
            dst: message::Destination::Email("user@example.com".parse().unwrap()),
            ..packet.clone()
        };

        assert_eq!(routes.for_message(&packet, None, None, None), vec![id("N1AA")]);
        assert_eq!(routes.for_message(&email, None, None, None), Vec::<station::Id>::new());
    }

    #[test]
    fn a_partner_reached_at_its_bbs_address_is_named_by_at_its_callsign() {
        let routes = Routes::new(&[make_partner("AB8PB-1")], &Settings::default());
        let at_bbs = make_header(message::Type::Personal, "KD8XYZ", "KD8QQQ", "AB8PB");
        let elsewhere = make_header(message::Type::Personal, "KD8XYZ", "KD8QQQ", "AB8PC");

        assert_eq!(routes.for_message(&at_bbs, None, None, None), vec![id("AB8PB-1")]);
        assert_eq!(routes.for_message(&elsewhere, None, None, None), Vec::<station::Id>::new());
    }

    #[test]
    fn the_history_chooses_among_equally_good_partners() {
        let first = ForwardRemoteConfig { to_calls: vec!["W1AW".into()], ..make_partner("N1AA") };
        let second = ForwardRemoteConfig { to_calls: vec!["W1AW".into()], ..make_partner("N2BB") };
        let routes = Routes::new(&[first, second], &Settings::default());
        let msg = make_header(message::Type::Personal, "N7LEM", "W1AW", "");

        assert_eq!(routes.for_message(&msg, None, None, None), vec![id("N1AA")]);

        let prefers = Prefers { partner: id("N2BB"), asked: std::cell::RefCell::default() };
        assert_eq!(routes.for_message(&msg, None, None, Some(&prefers)), vec![id("N2BB")]);
        assert_eq!(prefers.asked.borrow().as_slice(), ["W1AW"]);

        let at_bbs = make_header(message::Type::Personal, "N7LEM", "W1AW", "GB7XYZ");
        let keeps = |call: &str| ForwardRemoteConfig {
            at_calls: vec!["GB7XYZ".parse().unwrap()],
            ..make_partner(call)
        };
        let routes = Routes::new(&[keeps("N1AA"), keeps("N2BB")], &Settings::default());
        let prefers = Prefers { partner: id("N2BB"), asked: std::cell::RefCell::default() };
        assert_eq!(routes.for_message(&at_bbs, None, None, Some(&prefers)), vec![id("N2BB")]);
        assert_eq!(prefers.asked.borrow().as_slice(), ["GB7XYZ"]);
    }

    // --- WP routing fallback tests ---

    fn make_wp_store(dir: &tempfile::TempDir) -> urf::store::wp::Handle {
        urf::store::wp::Handle::open(&dir.path().join("wp.db")).unwrap()
    }

    #[test]
    fn wp_lookup_fills_empty_at() {
        use tempfile::TempDir;
        use urf::types::wp;

        let dir = TempDir::new().unwrap();
        let wp = make_wp_store(&dir);

        // Add WP record for N7LEM → home BBS is W1AW
        wp.update(
            &station::Callsign::new("N7LEM").unwrap(),
            wp::Type::User,
            &wp::UpdateInfo { homebbs: message::At::new("W1AW"), ..Default::default() },
            jiff::Timestamp::UNIX_EPOCH,
        )
        .unwrap();

        // Partner that routes to W1AW via AT match
        let mut p = make_partner("RELAY");
        p.at_calls = vec!["W1AW".parse().unwrap()];

        // Message to N7LEM with no AT — should find W1AW via WP
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result =
            Routes::new(&[p], &Settings::default()).for_message(&msg, Some(&wp), None, None);
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[test]
    fn wp_lookup_not_used_when_at_present() {
        use tempfile::TempDir;
        use urf::types::wp;

        let dir = TempDir::new().unwrap();
        let wp = make_wp_store(&dir);
        wp.update(
            &station::Callsign::new("N7LEM").unwrap(),
            wp::Type::User,
            &wp::UpdateInfo { homebbs: message::At::new("W1AW"), ..Default::default() },
            jiff::Timestamp::UNIX_EPOCH,
        )
        .unwrap();

        let mut p = make_partner("RELAY");
        p.at_calls = vec!["VK2RZ".parse().unwrap()];

        // Message with AT already set — WP not consulted
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "VK2RZ");
        let result =
            Routes::new(&[p], &Settings::default()).for_message(&msg, Some(&wp), None, None);
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[test]
    fn wp_lookup_no_record_returns_empty() {
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let wp = make_wp_store(&dir);

        let mut p = make_partner("RELAY");
        p.at_calls = vec!["W1AW".parse().unwrap()];

        // Message to unknown call — WP has no record
        let msg = make_header(message::Type::Personal, "VK2DOT", "UNKNOWN", "");
        let result =
            Routes::new(&[p], &Settings::default()).for_message(&msg, Some(&wp), None, None);
        assert!(result.is_empty());
    }

    #[test]
    fn wp_lookup_with_ha_patterns() {
        use tempfile::TempDir;
        use urf::types::wp;

        let dir = TempDir::new().unwrap();
        let wp = make_wp_store(&dir);
        wp.update(
            &station::Callsign::new("N7LEM").unwrap(),
            wp::Type::User,
            &wp::UpdateInfo { homebbs: message::At::new("W1AW.NOAM.USA"), ..Default::default() },
            jiff::Timestamp::UNIX_EPOCH,
        )
        .unwrap();

        let mut p = make_partner("RELAY");
        p.ha_patterns = vec!["USA".into()];

        // Message to N7LEM with no AT — WP gives "W1AW.NOAM.USA", matches HA pattern "USA"
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result =
            Routes::new(&[p], &Settings::default()).for_message(&msg, Some(&wp), None, None);
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[test]
    fn wp_lookup_traffic_routes_like_personal() {
        use tempfile::TempDir;
        use urf::types::wp;

        let dir = TempDir::new().unwrap();
        let wp = make_wp_store(&dir);
        wp.update(
            &station::Callsign::new("N7LEM").unwrap(),
            wp::Type::User,
            &wp::UpdateInfo { homebbs: message::At::new("W1AW"), ..Default::default() },
            jiff::Timestamp::UNIX_EPOCH,
        )
        .unwrap();

        let mut p = make_partner("RELAY");
        p.at_calls = vec!["W1AW".parse().unwrap()];

        let msg = make_header(message::Type::Traffic, "VK2DOT", "N7LEM", "");
        let result =
            Routes::new(&[p], &Settings::default()).for_message(&msg, Some(&wp), None, None);
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[test]
    fn wp_none_has_no_effect() {
        let mut p = make_partner("RELAY");
        p.at_calls = vec!["W1AW".parse().unwrap()];

        // No WP, no AT — can't route
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = Routes::new(&[p], &Settings::default()).for_message(&msg, None, None, None);
        assert!(result.is_empty());
    }

    // --- Profile HomeBBS routing tests ---

    fn make_profile_store(dir: &tempfile::TempDir) -> urf::store::profile::Handle {
        urf::store::profile::Handle::open(&dir.path().join("profiles.db")).unwrap()
    }

    #[test]
    fn profile_homebbs_fills_empty_at() {
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let profiles = make_profile_store(&dir);
        let mut p =
            profiles.get_or_create(&who("N7LEM"), Timestamp::from_second(1000).unwrap()).unwrap();
        p.homebbs = message::At::new("W1AW");
        profiles.put(p).unwrap();

        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["W1AW".parse().unwrap()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = Routes::new(&[partner], &Settings::default()).for_message(
            &msg,
            None,
            Some(&profiles),
            None,
        );
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[test]
    fn profile_homebbs_takes_priority_over_wp() {
        use tempfile::TempDir;
        use urf::types::wp;

        let dir = TempDir::new().unwrap();

        // Profile says N7LEM's home BBS is "PROFILE_BBS"
        let profiles = make_profile_store(&dir);
        let mut p =
            profiles.get_or_create(&who("N7LEM"), Timestamp::from_second(1000).unwrap()).unwrap();
        p.homebbs = message::At::new("PROFILE_BBS");
        profiles.put(p).unwrap();

        // WP says N7LEM's home BBS is "WP_BBS"
        let wp = make_wp_store(&dir);
        wp.update(
            &station::Callsign::new("N7LEM").unwrap(),
            wp::Type::User,
            &wp::UpdateInfo { homebbs: message::At::new("WP_BBS"), ..Default::default() },
            jiff::Timestamp::UNIX_EPOCH,
        )
        .unwrap();

        // Partner routes to PROFILE_BBS
        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["PROFILE_BBS".parse().unwrap()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = Routes::new(&[partner], &Settings::default()).for_message(
            &msg,
            Some(&wp),
            Some(&profiles),
            None,
        );
        assert_eq!(result, vec![id("RELAY")]); // Profile HB used, not WP
    }

    #[test]
    fn profile_homebbs_falls_back_to_wp() {
        use tempfile::TempDir;
        use urf::types::wp;

        let dir = TempDir::new().unwrap();

        // Profile exists but no homebbs set
        let profiles = make_profile_store(&dir);
        profiles.get_or_create(&who("N7LEM"), Timestamp::from_second(1000).unwrap()).unwrap();

        // WP has a homebbs
        let wp = make_wp_store(&dir);
        wp.update(
            &station::Callsign::new("N7LEM").unwrap(),
            wp::Type::User,
            &wp::UpdateInfo { homebbs: message::At::new("WP_BBS"), ..Default::default() },
            jiff::Timestamp::UNIX_EPOCH,
        )
        .unwrap();

        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["WP_BBS".parse().unwrap()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = Routes::new(&[partner], &Settings::default()).for_message(
            &msg,
            Some(&wp),
            Some(&profiles),
            None,
        );
        assert_eq!(result, vec![id("RELAY")]); // WP fallback works
    }

    #[test]
    fn no_homebbs_leaves_routing_unchanged() {
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let profiles = make_profile_store(&dir);

        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["W1AW".parse().unwrap()];

        // No profile, no WP — can't route
        let msg = make_header(message::Type::Personal, "VK2DOT", "UNKNOWN", "");
        let result = Routes::new(&[partner], &Settings::default()).for_message(
            &msg,
            None,
            Some(&profiles),
            None,
        );
        assert!(result.is_empty());
    }

    fn at_home(call: &str, hierarchical_address: &str) -> ForwardRemoteConfig {
        ForwardRemoteConfig {
            hierarchical_address: Address::of_route(hierarchical_address, Continents::TwoLetter),
            ..make_partner(call)
        }
    }

    fn here(hierarchical_address: &str) -> Settings {
        Settings {
            hierarchical_address: Address::of_route(hierarchical_address, Continents::TwoLetter),
            ..Settings::default()
        }
    }

    fn sent(routes: &Routes, msg: &message::Header) -> Vec<String> {
        routes.for_message(msg, None, None, None).iter().map(station::Id::to_string).collect()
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
        let routes = Routes::new(&partners, &here("W1AW.GBR.EU"));
        assert_eq!(sent(&routes, &bulletin("EU")), ["G8BPQ", "DB0FOO"]);

        // A bulletin to Germany has not arrived yet, so it follows the
        // routes for a personal message, and only the partner in Germany
        // has one.
        assert_eq!(sent(&routes, &bulletin("DEU.EU")), ["DB0FOO"]);

        // At a station in Germany the same bulletin has arrived, so it
        // goes to every partner in Germany, whether or not the partner
        // has a route for a personal message.
        let routes = Routes::new(&partners, &here("DB0BAR.DEU.EU"));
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
        let routes = Routes::new(&partners, &here("GB7XXX.GBR.EU"));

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
        let routes = Routes::new(&partners, &here("GB7YYY.GBR.EU"));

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
        by_bbs.at_calls = vec!["VK2DOT".parse().unwrap()];
        let mut shallow = make_partner("DB0FOO");
        shallow.ha_patterns_personal = vec!["OC".into()];
        let mut deep = make_partner("VK3XX");
        deep.ha_patterns_personal = vec!["AUS.OC".into()];
        let partners = vec![by_call, by_bbs, shallow, deep];
        let routes = Routes::new(&partners, &here("W1AW.CT.USA.NA"));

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

        let routes = Routes::new(&partners, &here("W1AW.CT.USA.NA"));
        assert_eq!(sent(&routes, &msg), ["VK3XX"], "the first of them");

        let routes = Routes::new(
            &partners,
            &Settings { forward_personal_to_many: true, ..here("W1AW.CT.USA.NA") },
        );
        assert_eq!(sent(&routes, &msg), ["VK3XX", "VK5YY"]);
    }

    #[test]
    fn traffic_goes_to_one_partner_even_when_personal_messages_go_to_many() {
        let mut one = make_partner("VK3XX");
        one.ha_patterns_personal = vec!["AUS.OC".into()];
        let mut two = make_partner("VK5YY");
        two.ha_patterns_personal = vec!["AUS.OC".into()];
        let routes = Routes::new(
            &[one, two],
            &Settings { forward_personal_to_many: true, ..here("W1AW.CT.USA.NA") },
        );
        let traffic = make_header(message::Type::Traffic, "N7LEM", "VK2ABC", "VK2DOT.NSW.AUS");
        assert_eq!(sent(&routes, &traffic), ["VK3XX"]);
    }

    #[test]
    fn the_first_of_two_equally_long_wildcards_wins() {
        let mut first = make_partner("G8BPQ");
        first.at_calls = vec!["VK*".parse().unwrap()];
        let mut second = make_partner("VK3XX");
        second.at_calls = vec!["VK*".parse().unwrap()];
        let routes = Routes::new(&[first, second], &here("W1AW.CT.USA.NA"));
        assert_eq!(sent(&routes, &personal("VK2ABC", "VK2DOT.NSW.AUS")), ["G8BPQ"]);
    }

    #[test]
    fn a_wildcarded_bbs_is_the_last_word_and_the_longest_wins() {
        let mut short = make_partner("G8BPQ");
        short.at_calls = vec!["VK*".parse().unwrap()];
        let mut long = make_partner("VK3XX");
        long.at_calls = vec!["VK2*".parse().unwrap()];
        let partners = vec![short, long];
        let routes = Routes::new(&partners, &here("W1AW.CT.USA.NA"));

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
        let routes = Routes::new(&partners, &here("GB7XXX.GBR.EU"));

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
        let routes = Routes::new(&partners, &here("GB7XXX.GBR.EU"));

        assert!(sent(&routes, &bulletin("EU")).is_empty());
        assert!(sent(&routes, &bulletin("DEU.EU")).is_empty());
        assert_eq!(sent(&routes, &personal("N7LEM", "W1AW.CT.USA")), ["G8BPQ"]);
    }

    mod laws {
        use super::*;
        use proptest::prelude::*;

        const STATIONS: &[&str] = &["N7LEM", "N7LEM-1", "W1AW", "G8BPQ", "VK2DOT-2", "DB0FOO"];
        const CALLS: &[&str] = &["N7LEM", "W1AW", "G8BPQ", "VK2DOT", "ALL", "WX"];
        const AREAS: &[&str] = &[
            "WW",
            "EU",
            "GBR.EU",
            "DEU.EU",
            "NA",
            "USA.NA",
            "CT.USA.NA",
            "AUS",
            "NSW.AUS",
            "#DEUTSCH",
            "N7LEM",
            "W1AW.CT.USA",
            "G8BPQ.GBR.EU",
            "VK2DOT.NSW.AUS",
            "DB0FOO.DEU",
        ];
        const BBSS: &[&str] =
            &["N7LEM", "W1AW", "G8BPQ", "VK2DOT", "DB0FOO", "GB7XYZ", "VK*", "G*"];

        fn station() -> impl Strategy<Value = station::Id> {
            prop::sample::select(STATIONS).prop_map(|s| station::Id::parse(s).unwrap())
        }

        fn some<T: Clone + std::fmt::Debug + 'static>(
            from: &'static [T],
        ) -> impl Strategy<Value = Vec<T>> {
            prop::collection::vec(prop::sample::select(from), 0..3)
        }

        fn partner() -> impl Strategy<Value = ForwardRemoteConfig> {
            (
                station(),
                some(CALLS),
                some(BBSS),
                some(AREAS),
                some(AREAS),
                prop::option::of(prop::sample::select(AREAS)),
                any::<(bool, bool)>(),
            )
                .prop_map(|(id, to, at, bulletin, personal, home, (enabled, only))| {
                    ForwardRemoteConfig {
                        to_calls: to.iter().map(|&c| c.into()).collect(),
                        at_calls: at.iter().map(|at| at.parse().unwrap()).collect(),
                        ha_patterns: bulletin.iter().map(|&a| a.to_owned()).collect(),
                        ha_patterns_personal: personal.iter().map(|&a| a.to_owned()).collect(),
                        hierarchical_address: home
                            .and_then(|h| Address::of_route(h, Continents::TwoLetter)),
                        enabled: enabled || only,
                        personal_only: only && !enabled,
                        ..ForwardRemoteConfig::new(id)
                    }
                })
        }

        fn settings() -> impl Strategy<Value = Settings> {
            (
                prop::option::of(station()),
                prop::option::of(prop::sample::select(AREAS)),
                prop::sample::select(vec![Continents::TwoLetter, Continents::FourLetter]),
                any::<bool>(),
            )
                .prop_map(|(local, here, continents, many)| Settings {
                    local,
                    hierarchical_address: here.and_then(|h| Address::of_route(h, continents)),
                    continents,
                    forward_personal_to_many: many,
                })
        }

        fn header() -> impl Strategy<Value = message::Header> {
            (
                prop::sample::select(vec![
                    message::Type::Personal,
                    message::Type::Bulletin,
                    message::Type::Traffic,
                ]),
                prop::sample::select(CALLS),
                prop::option::of(prop::sample::select(AREAS)),
            )
                .prop_map(|(msg_type, to, at)| {
                    make_header(msg_type, "KD8XYZ", to, at.unwrap_or(""))
                })
        }

        struct Picks;

        impl History for Picks {
            fn best_partner(&self, dst: &str, among: &[station::Id]) -> Option<station::Id> {
                among.get(dst.len() % among.len().max(1)).cloned()
            }
        }

        fn routed(
            partners: &[ForwardRemoteConfig],
            settings: &Settings,
            msg: &message::Header,
            history: bool,
        ) -> Vec<station::Id> {
            let history: Option<&dyn History> = if history { Some(&Picks) } else { None };
            Routes::new(partners, settings).for_message(msg, None, None, history)
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn routing_never_chooses_the_local_station(
                partners in prop::collection::vec(partner(), 0..6),
                settings in settings(),
                msg in header(),
                history in any::<bool>(),
            ) {
                let local = settings.local;
                let chosen = routed(&partners, &settings, &msg, history);
                prop_assert!(
                    local.as_ref().is_none_or(|local| !chosen.contains(local)),
                    "{chosen:?} includes {local:?}"
                );
            }

            #[test]
            fn routing_never_floods_personal_mail(
                partners in prop::collection::vec(partner(), 0..6),
                settings in settings(),
                msg in header(),
                history in any::<bool>(),
            ) {
                let settings = Settings { forward_personal_to_many: false, ..settings };
                let chosen = routed(&partners, &settings, &msg, history);
                if msg.msg_type != message::Type::Bulletin {
                    prop_assert!(chosen.len() <= 1, "{chosen:?}");
                }
            }

            #[test]
            fn routing_gives_the_same_answer_for_equal_inputs(
                partners in prop::collection::vec(partner(), 0..6),
                settings in settings(),
                msg in header(),
                history in any::<bool>(),
            ) {
                let first = routed(&partners, &settings, &msg, history);
                let again = routed(&partners.clone(), &settings.clone(), &msg.clone(), history);
                prop_assert_eq!(first, again);
            }
        }
    }
}
