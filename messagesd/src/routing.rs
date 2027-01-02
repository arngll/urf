// SPDX-License-Identifier: ISC

//! Message routing: which partners a message is forwarded to.
//!
//! Design: [mail-routing](/docs/messagesd/design/mail-routing.md)

use bstr::{BStr, BString, ByteSlice};
use messagesd_client::delivery::{self, Unsent};
use messagesd_client::forward::internet_gateway;
use urf::station;
use urf_config::AtCall;
use urf_config::ForwardRemoteConfig;
use urf_config::MailConfig;
use urf_mail::caller::NotProved;
use urf_mail::ha::{Address, Continents};
use urf_mail::{Caller, Gateway, message, octets};
use urf_store::StoreError;
use userd_client::profile;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Userd(#[from] userd_client::Error),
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
    bbs: &'a BStr,
    destination: &'a BStr,
    kind: message::Type,
}

impl Addressed<'_> {
    fn is_bulletin(&self) -> bool {
        self.kind == message::Type::Bulletin
    }
}

impl Partner {
    fn of(
        config: &ForwardRemoteConfig,
        local: &station::Id,
        continents: Continents,
    ) -> Option<Self> {
        if !config.enabled {
            return None;
        }
        let id = config.id;
        if id == *local {
            return None;
        }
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

    fn keeps(&self, bbs: &BStr) -> bool {
        !bbs.is_empty()
            && (bbs.eq_ignore_ascii_case(self.id.operator().as_str().as_bytes())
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

    fn starts_with(&self, bbs: &BStr) -> Option<usize> {
        self.starts.iter().filter(|start| bbs.starts_with(start.as_bytes())).map(String::len).max()
    }
}

async fn at_home(
    dst: &message::Destination,
    profiles: &profile::Handle,
) -> Result<Option<delivery::Addressed>, userd_client::Error> {
    let message::Destination::Station { to, at: None } = dst else { return Ok(None) };
    let Some(addressee) = octets::parse::<station::Id>(to) else { return Ok(None) };
    let home = profiles.home_address(addressee.operator()).await?;
    Ok(home.map(|home| delivery::Addressed {
        dst: message::Destination::Station { to: to.clone(), at: Some(home.value) },
        home: Some(home.source),
    }))
}

pub(crate) fn goes_to_the_internet(partners: &[station::Id]) -> bool {
    partners.contains(&internet_gateway())
}

pub trait History: Sync {
    fn best_partner(&self, dst: &BStr, among: &[station::Id]) -> Option<station::Id>;
}

pub struct Routes {
    local: station::Id,
    partners: Vec<Partner>,
    here: Address,
    continents: Continents,
    to_every_best: bool,
    gateway: Option<Gateway>,
}

impl Routes {
    pub fn new(mail: &MailConfig, local: station::Id, gateway: Option<Gateway>) -> Self {
        let continents = mail.continents;
        Self {
            local,
            partners: mail
                .forward_remotes
                .iter()
                .filter_map(|partner| Partner::of(partner, &local, continents))
                .collect(),
            here: mail.hierarchical_address.clone().unwrap_or_else(Address::world),
            continents,
            to_every_best: mail.forward_personal_to_many,
            gateway,
        }
    }

    pub async fn addressed(
        &self,
        caller: Caller,
        kind: message::Type,
        dst: message::Destination,
        profiles: &profile::Handle,
    ) -> Result<delivery::Addressed, Unsent> {
        dst.may_be_sent(kind)?;
        if self.gateway.is_none() && matches!(dst, message::Destination::Email(_)) {
            return Err(Unsent::NoGateway);
        }
        let at_home = match kind {
            message::Type::Personal => at_home(&dst, profiles).await.unwrap_or_else(|e| {
                log::warn!("the home BBS of {:?} is not known now: {e}", dst.to_bstring());
                None
            }),
            message::Type::Bulletin | message::Type::Traffic => None,
        };
        let addressed = at_home.unwrap_or(delivery::Addressed { dst, home: None });
        self.admits(caller, kind, &addressed.dst, profiles).await?;
        Ok(addressed)
    }

    pub async fn admits(
        &self,
        caller: Caller,
        kind: message::Type,
        dst: &message::Destination,
        profiles: &profile::Handle,
    ) -> Result<(), Unsent> {
        if caller.is_believed() || self.gateway.is_none() {
            return Ok(());
        }
        let partners = self.for_message(kind, dst, profiles, None).await.map_err(|e| {
            log::warn!("where {:?} reads mail is not known now: {e}", dst.to_bstring());
            Unsent::Unanswered
        })?;
        if goes_to_the_internet(&partners) {
            return Err(NotProved.into());
        }
        Ok(())
    }

    pub async fn for_message(
        &self,
        kind: message::Type,
        dst: &message::Destination,
        profiles: &profile::Handle,
        history: Option<&dyn History>,
    ) -> Result<Vec<station::Id>, userd_client::Error> {
        let destination = self.destination(dst);
        let taken = self.decide(kind, dst, destination.as_bstr(), history);
        if !taken.is_empty() || kind == message::Type::Bulletin {
            return Ok(taken);
        }
        let Some(at_home) = at_home(dst, profiles).await? else { return Ok(taken) };
        Ok(self.decide(kind, &at_home.dst, destination.as_bstr(), history))
    }

    pub fn destination(&self, dst: &message::Destination) -> BString {
        let message::Destination::Station { to, at } = dst else { return dst.to_bstring() };
        let area = at.as_ref().and_then(|at| Address::of_message(at.as_bstr(), self.continents));
        match area.as_ref().map(Address::at_bbs) {
            Some(bbs) if !bbs.is_empty() => bbs.to_owned(),
            _ => to.as_bstr().to_owned(),
        }
    }

    fn decide(
        &self,
        msg_type: message::Type,
        dst: &message::Destination,
        destination: &BStr,
        history: Option<&dyn History>,
    ) -> Vec<station::Id> {
        if self.gateway.as_ref().is_some_and(|gateway| gateway.carries(dst)) {
            return vec![internet_gateway()];
        }
        let message::Destination::Station { to, at } = dst else { return Vec::new() };
        if at.as_ref().is_some_and(|at| at.is_at_bbs(self.local.operator())) {
            return Vec::new();
        }
        let area = at.as_ref().and_then(|at| Address::of_message(at.as_bstr(), self.continents));
        let message = Addressed {
            to,
            area: area.as_ref(),
            bbs: area.as_ref().map(Address::at_bbs).unwrap_or_default(),
            destination,
            kind: msg_type,
        };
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
                let chosen = history
                    .and_then(|history| history.best_partner(message.destination, &found))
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
    use crate::test_util::absent_users;
    use jiff::Timestamp;
    use urf::station;
    use urf::station::testing::who;
    use urf_mail::message;
    use urf_mail::message::testing::recipient;
    use userd_client::profile::Change;

    fn make_header(msg_type: message::Type, from: &str, to: &str, at: &str) -> message::Header {
        message::Header {
            dst: urf_mail::message::testing::station(to, at),
            body_length: 10,
            ..urf_mail::message::testing::header(
                1,
                msg_type,
                from,
                to,
                "Test",
                Timestamp::UNIX_EPOCH,
            )
        }
    }

    fn id(s: &str) -> station::Id {
        s.parse().unwrap()
    }

    fn make_partner(call: &str) -> ForwardRemoteConfig {
        ForwardRemoteConfig::new(call.parse::<station::Id>().unwrap())
    }

    struct Prefers {
        partner: station::Id,
        asked: std::sync::Mutex<Vec<BString>>,
    }

    impl History for Prefers {
        fn best_partner(&self, dst: &BStr, _among: &[station::Id]) -> Option<station::Id> {
            self.asked.lock().unwrap().push(dst.to_owned());
            Some(self.partner)
        }
    }

    fn routing_to(partners: &[ForwardRemoteConfig], mail: MailConfig) -> Routes {
        let mail = MailConfig { forward_remotes: partners.to_vec(), ..mail };
        Routes::new(&mail, id("TEST"), None)
    }

    fn with_a_gateway(bbs: Option<&str>) -> Routes {
        let mail =
            MailConfig { forward_remotes: vec![takes_everything()], ..MailConfig::default() };
        let gateway = Gateway { bbs: bbs.and_then(message::At::new) };
        Routes::new(&mail, id("TEST"), Some(gateway))
    }

    fn to_ann() -> message::Header {
        let dst = message::Destination::Email("ann@example.org".parse().unwrap());
        message::Header { dst, ..personal("ANN", "") }
    }

    fn takes_everything() -> ForwardRemoteConfig {
        ForwardRemoteConfig {
            to_calls: vec![recipient("VK2DOT"), recipient("ALL")],
            at_calls: vec!["*".parse().unwrap()],
            ..make_partner("W1AW")
        }
    }

    #[tokio::test]
    async fn the_gateway_takes_email_and_the_mail_for_its_bbs_and_no_partner_does() {
        let routes = with_a_gateway(Some("ampr.org"));

        assert_eq!(sent(&routes, &to_ann()).await, ["SMTP"]);
        assert_eq!(sent(&routes, &personal("VK2DOT", "AMPR.ORG")).await, ["SMTP"]);
        assert_eq!(sent(&routes, &bulletin("AMPR.ORG")).await, ["SMTP"]);
        assert_eq!(sent(&routes, &personal("VK2DOT", "GB7XYZ")).await, ["W1AW"]);
        assert_eq!(sent(&routes, &personal("VK2DOT", "")).await, ["W1AW"]);
    }

    #[tokio::test]
    async fn the_gateway_takes_the_mail_for_a_user_whose_home_bbs_it_carries() {
        let profiles = make_profile_store();
        at_home_at(&profiles, "AMPR.ORG").await;
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        for (carried, queues) in [("ampr.org", vec![id("SMTP")]), ("example.org", vec![])] {
            let gateway = Gateway { bbs: message::At::new(carried) };
            let routes = Routes::new(&MailConfig::default(), id("TEST"), Some(gateway));
            assert_eq!(
                routes.for_message(msg.msg_type, &msg.dst, &profiles, None).await.unwrap(),
                queues
            );
        }
    }

    #[tokio::test]
    async fn a_gateway_that_carries_no_bbs_takes_email_alone() {
        let routes = with_a_gateway(None);

        assert_eq!(sent(&routes, &to_ann()).await, ["SMTP"]);
        assert_eq!(sent(&routes, &personal("VK2DOT", "AMPR.ORG")).await, ["W1AW"]);
        assert_eq!(sent(&routes, &personal("VK2DOT", "")).await, ["W1AW"]);
    }

    #[tokio::test]
    async fn an_email_destination_goes_to_no_partner() {
        let partner = ForwardRemoteConfig {
            to_calls: vec![recipient("USER")],
            at_calls: vec!["EXAMPLE.COM".parse().unwrap()],
            ..make_partner("N1AA")
        };
        let routes = routing_to(&[partner], MailConfig::default());
        let packet = make_header(message::Type::Personal, "N7LEM", "user", "example.com");
        let email = message::Header {
            dst: message::Destination::Email("user@example.com".parse().unwrap()),
            ..packet.clone()
        };

        assert_eq!(
            routes
                .for_message(packet.msg_type, &packet.dst, &absent_users().profiles, None)
                .await
                .unwrap(),
            vec![id("N1AA")]
        );
        assert_eq!(
            routes
                .for_message(email.msg_type, &email.dst, &absent_users().profiles, None)
                .await
                .unwrap(),
            Vec::<station::Id>::new()
        );
    }

    #[tokio::test]
    async fn a_partner_reached_at_its_bbs_address_is_named_by_at_its_callsign() {
        let routes = routing_to(&[make_partner("AB8PB-1")], MailConfig::default());
        let at_bbs = make_header(message::Type::Personal, "KD8XYZ", "KD8QQQ", "AB8PB");
        let elsewhere = make_header(message::Type::Personal, "KD8XYZ", "KD8QQQ", "AB8PC");

        assert_eq!(
            routes
                .for_message(at_bbs.msg_type, &at_bbs.dst, &absent_users().profiles, None)
                .await
                .unwrap(),
            vec![id("AB8PB-1")]
        );
        assert_eq!(
            routes
                .for_message(elsewhere.msg_type, &elsewhere.dst, &absent_users().profiles, None)
                .await
                .unwrap(),
            Vec::<station::Id>::new()
        );
    }

    #[tokio::test]
    async fn the_history_chooses_among_equally_good_partners() {
        let first =
            ForwardRemoteConfig { to_calls: vec![recipient("W1AW")], ..make_partner("N1AA") };
        let second =
            ForwardRemoteConfig { to_calls: vec![recipient("W1AW")], ..make_partner("N2BB") };
        let routes = routing_to(&[first, second], MailConfig::default());
        let msg = make_header(message::Type::Personal, "N7LEM", "W1AW", "");

        assert_eq!(
            routes
                .for_message(msg.msg_type, &msg.dst, &absent_users().profiles, None)
                .await
                .unwrap(),
            vec![id("N1AA")]
        );

        let prefers = Prefers { partner: id("N2BB"), asked: std::sync::Mutex::default() };
        assert_eq!(
            routes
                .for_message(msg.msg_type, &msg.dst, &absent_users().profiles, Some(&prefers))
                .await
                .unwrap(),
            vec![id("N2BB")]
        );
        assert_eq!(prefers.asked.lock().unwrap().as_slice(), ["W1AW"]);

        let at_bbs = make_header(message::Type::Personal, "N7LEM", "W1AW", "GB7XYZ");
        let keeps = |call: &str| ForwardRemoteConfig {
            at_calls: vec!["GB7XYZ".parse().unwrap()],
            ..make_partner(call)
        };
        let routes = routing_to(&[keeps("N1AA"), keeps("N2BB")], MailConfig::default());
        let prefers = Prefers { partner: id("N2BB"), asked: std::sync::Mutex::default() };
        assert_eq!(
            routes
                .for_message(at_bbs.msg_type, &at_bbs.dst, &absent_users().profiles, Some(&prefers))
                .await
                .unwrap(),
            vec![id("N2BB")]
        );
        assert_eq!(prefers.asked.lock().unwrap().as_slice(), ["GB7XYZ"]);
    }

    #[tokio::test]
    async fn the_history_is_asked_for_the_callsign_when_only_the_home_bbs_names_a_bbs() {
        let profiles = make_profile_store();
        at_home_at(&profiles, "W1AW").await;
        let keeps = |call: &str| ForwardRemoteConfig {
            at_calls: vec!["W1AW".parse().unwrap()],
            ..make_partner(call)
        };
        let routes = routing_to(&[keeps("N1AA"), keeps("N2BB")], MailConfig::default());
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let prefers = Prefers { partner: id("N2BB"), asked: std::sync::Mutex::default() };
        assert_eq!(
            routes.for_message(msg.msg_type, &msg.dst, &profiles, Some(&prefers)).await.unwrap(),
            vec![id("N2BB")]
        );
        assert_eq!(prefers.asked.lock().unwrap().as_slice(), ["N7LEM"]);
    }

    // --- WP routing fallback tests ---

    #[tokio::test]
    async fn wp_lookup_fills_empty_at() {
        use userd_client::wp;

        let profiles = make_profile_store();
        let wp = profiles.white_pages();

        // Add WP record for N7LEM → home BBS is W1AW
        wp.update(
            &"N7LEM".parse::<station::Callsign>().unwrap(),
            wp::Type::User,
            &wp::UpdateInfo { homebbs: message::At::new("W1AW"), ..Default::default() },
            jiff::Timestamp::UNIX_EPOCH,
        )
        .await
        .unwrap();

        // Partner that routes to W1AW via AT match
        let mut p = make_partner("RELAY");
        p.at_calls = vec!["W1AW".parse().unwrap()];

        // Message to N7LEM with no AT — should find W1AW via WP
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = routing_to(&[p], MailConfig::default())
            .for_message(msg.msg_type, &msg.dst, &profiles, None)
            .await
            .unwrap();
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[tokio::test]
    async fn wp_lookup_not_used_when_at_present() {
        use userd_client::wp;

        let profiles = make_profile_store();
        let wp = profiles.white_pages();
        wp.update(
            &"N7LEM".parse::<station::Callsign>().unwrap(),
            wp::Type::User,
            &wp::UpdateInfo { homebbs: message::At::new("W1AW"), ..Default::default() },
            jiff::Timestamp::UNIX_EPOCH,
        )
        .await
        .unwrap();

        let mut p = make_partner("RELAY");
        p.at_calls = vec!["VK2RZ".parse().unwrap()];

        // Message with AT already set — WP not consulted
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "VK2RZ");
        let result = routing_to(&[p], MailConfig::default())
            .for_message(msg.msg_type, &msg.dst, &profiles, None)
            .await
            .unwrap();
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[tokio::test]
    async fn wp_lookup_no_record_returns_empty() {
        let profiles = make_profile_store();

        let mut p = make_partner("RELAY");
        p.at_calls = vec!["W1AW".parse().unwrap()];

        // Message to unknown call — WP has no record
        let msg = make_header(message::Type::Personal, "VK2DOT", "UNKNOWN", "");
        let result = routing_to(&[p], MailConfig::default())
            .for_message(msg.msg_type, &msg.dst, &profiles, None)
            .await
            .unwrap();
        assert!(result.is_empty());
    }

    #[tokio::test]
    async fn wp_lookup_with_ha_patterns() {
        use userd_client::wp;

        let profiles = make_profile_store();
        let wp = profiles.white_pages();
        wp.update(
            &"N7LEM".parse::<station::Callsign>().unwrap(),
            wp::Type::User,
            &wp::UpdateInfo { homebbs: message::At::new("W1AW.NOAM.USA"), ..Default::default() },
            jiff::Timestamp::UNIX_EPOCH,
        )
        .await
        .unwrap();

        let mut p = make_partner("RELAY");
        p.ha_patterns = vec!["USA".into()];

        // Message to N7LEM with no AT — WP gives "W1AW.NOAM.USA", matches HA pattern "USA"
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = routing_to(&[p], MailConfig::default())
            .for_message(msg.msg_type, &msg.dst, &profiles, None)
            .await
            .unwrap();
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[tokio::test]
    async fn wp_lookup_traffic_routes_like_personal() {
        use userd_client::wp;

        let profiles = make_profile_store();
        let wp = profiles.white_pages();
        wp.update(
            &"N7LEM".parse::<station::Callsign>().unwrap(),
            wp::Type::User,
            &wp::UpdateInfo { homebbs: message::At::new("W1AW"), ..Default::default() },
            jiff::Timestamp::UNIX_EPOCH,
        )
        .await
        .unwrap();

        let mut p = make_partner("RELAY");
        p.at_calls = vec!["W1AW".parse().unwrap()];

        let msg = make_header(message::Type::Traffic, "VK2DOT", "N7LEM", "");
        let result = routing_to(&[p], MailConfig::default())
            .for_message(msg.msg_type, &msg.dst, &profiles, None)
            .await
            .unwrap();
        assert_eq!(result, vec![id("RELAY")]);
    }

    // --- Profile HomeBBS routing tests ---

    fn make_profile_store() -> userd_client::profile::Handle {
        userd::test_util::served().client.profiles
    }

    async fn at_home_at(profiles: &userd_client::profile::Handle, homebbs: &str) {
        let change = Change { homebbs: Some(message::At::new(homebbs)), ..Change::default() };
        profiles.change(&who("N7LEM"), &change).await.unwrap();
    }

    async fn the_white_pages_say(profiles: &userd_client::profile::Handle, homebbs: &str) {
        use userd_client::wp;

        let info = wp::UpdateInfo { homebbs: message::At::new(homebbs), ..Default::default() };
        let later = Timestamp::from_second(1_800_000_000).unwrap();
        let taken = profiles
            .white_pages()
            .update(&who("N7LEM"), wp::Type::User, &info, later)
            .await
            .unwrap();
        assert!(taken);
    }

    #[tokio::test]
    async fn profile_homebbs_fills_empty_at() {
        let profiles = make_profile_store();
        at_home_at(&profiles, "W1AW").await;

        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["W1AW".parse().unwrap()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = routing_to(&[partner], MailConfig::default())
            .for_message(msg.msg_type, &msg.dst, &profiles, None)
            .await
            .unwrap();
        assert_eq!(result, vec![id("RELAY")]);
    }

    #[tokio::test]
    async fn profile_homebbs_takes_priority_over_wp() {
        // Profile says N7LEM's home BBS is "PROFILE_BBS"
        let profiles = make_profile_store();
        at_home_at(&profiles, "PROFILE_BBS").await;

        // WP says N7LEM's home BBS is "WP_BBS"
        the_white_pages_say(&profiles, "WP_BBS").await;

        // Partner routes to PROFILE_BBS
        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["PROFILE_BBS".parse().unwrap()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = routing_to(&[partner], MailConfig::default())
            .for_message(msg.msg_type, &msg.dst, &profiles, None)
            .await
            .unwrap();
        assert_eq!(result, vec![id("RELAY")]); // Profile HB used, not WP
    }

    #[tokio::test]
    async fn profile_homebbs_falls_back_to_wp() {
        // Profile exists but no homebbs set
        let profiles = make_profile_store();
        profiles.change(&who("N7LEM"), &Change::default()).await.unwrap();

        // WP has a homebbs
        the_white_pages_say(&profiles, "WP_BBS").await;

        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["WP_BBS".parse().unwrap()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = routing_to(&[partner], MailConfig::default())
            .for_message(msg.msg_type, &msg.dst, &profiles, None)
            .await
            .unwrap();
        assert_eq!(result, vec![id("RELAY")]); // WP fallback works
    }

    #[tokio::test]
    async fn a_home_bbs_the_user_gave_is_not_passed_over_for_the_white_pages() {
        let profiles = make_profile_store();
        at_home_at(&profiles, "PROFILE_BBS").await;
        the_white_pages_say(&profiles, "WP_BBS").await;

        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["WP_BBS".parse().unwrap()];

        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let result = routing_to(&[partner], MailConfig::default())
            .for_message(msg.msg_type, &msg.dst, &profiles, None)
            .await
            .unwrap();
        assert_eq!(result, vec![]);
    }

    #[tokio::test]
    async fn a_hierarchical_address_gives_a_route_to_a_user_whose_home_bbs_is_a_hostname() {
        let profiles = make_profile_store();
        let partner = ForwardRemoteConfig {
            ha_patterns: vec!["MA.USA.NOAM".to_owned()],
            ..make_partner("W1AW")
        };
        let routes = routing_to(&[partner], MailConfig::default());
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");
        let partners =
            async || routes.for_message(msg.msg_type, &msg.dst, &profiles, None).await.unwrap();

        at_home_at(&profiles, "KZ2X.AMPR.ORG").await;
        assert_eq!(partners().await, []);

        let address = Change {
            hier: Some(urf_mail::ha::Bbs::new("KZ2X.#EMA.MA.USA.NOAM")),
            ..Change::default()
        };
        profiles.change(&who("N7LEM"), &address).await.unwrap();
        assert_eq!(partners().await, [id("W1AW")]);
    }

    #[tokio::test]
    async fn a_message_is_addressed_to_the_hierarchical_address_the_profile_gives() {
        let profiles = make_profile_store();
        let both = Change {
            homebbs: Some(message::At::new("KZ2X.AMPR.ORG")),
            hier: Some(urf_mail::ha::Bbs::new("KZ2X.#EMA.MA.USA.NOAM")),
            ..Change::default()
        };
        profiles.change(&who("N7LEM"), &both).await.unwrap();
        let msg = make_header(message::Type::Personal, "VK2DOT", "N7LEM", "");

        let addressed = routing_to(&[], MailConfig::default())
            .addressed(Caller::OverTheAir, msg.msg_type, msg.dst, &profiles)
            .await
            .unwrap();

        assert_eq!(
            addressed.dst,
            urf_mail::message::testing::station("N7LEM", "KZ2X.#EMA.MA.USA.NOAM")
        );
        assert_eq!(addressed.home, Some(profile::Source::Profile));
    }

    #[tokio::test]
    async fn no_homebbs_leaves_routing_unchanged() {
        let profiles = make_profile_store();

        let mut partner = make_partner("RELAY");
        partner.at_calls = vec!["W1AW".parse().unwrap()];

        // No profile, no WP — can't route
        let msg = make_header(message::Type::Personal, "VK2DOT", "UNKNOWN", "");
        let result = routing_to(&[partner], MailConfig::default())
            .for_message(msg.msg_type, &msg.dst, &profiles, None)
            .await
            .unwrap();
        assert!(result.is_empty());
    }

    fn at_home(call: &str, hierarchical_address: &str) -> ForwardRemoteConfig {
        ForwardRemoteConfig {
            hierarchical_address: Address::of_route(hierarchical_address, Continents::TwoLetter),
            ..make_partner(call)
        }
    }

    fn here(hierarchical_address: &str) -> MailConfig {
        MailConfig {
            hierarchical_address: Address::of_route(hierarchical_address, Continents::TwoLetter),
            ..MailConfig::default()
        }
    }

    async fn sent(routes: &Routes, msg: &message::Header) -> Vec<String> {
        routes
            .for_message(msg.msg_type, &msg.dst, &absent_users().profiles, None)
            .await
            .unwrap()
            .iter()
            .map(station::Id::to_string)
            .collect()
    }

    fn bulletin(at: &str) -> message::Header {
        make_header(message::Type::Bulletin, "N7LEM", "ALL", at)
    }

    fn personal(to: &str, at: &str) -> message::Header {
        make_header(message::Type::Personal, "N7LEM", to, at)
    }

    #[tokio::test]
    async fn a_bulletin_is_directed_until_it_reaches_our_area_and_then_floods() {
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
        let routes = routing_to(&partners, here("W1AW.GBR.EU"));
        assert_eq!(sent(&routes, &bulletin("EU")).await, ["G8BPQ", "DB0FOO"]);

        // A bulletin to Germany has not arrived yet, so it follows the
        // routes for a personal message, and only the partner in Germany
        // has one.
        assert_eq!(sent(&routes, &bulletin("DEU.EU")).await, ["DB0FOO"]);

        // At a station in Germany the same bulletin has arrived, so it
        // goes to every partner in Germany, whether or not the partner
        // has a route for a personal message.
        let routes = routing_to(&partners, here("DB0BAR.DEU.EU"));
        assert_eq!(sent(&routes, &bulletin("DEU.EU")).await, ["DB0FOO", "DB0BAZ"]);
    }

    #[tokio::test]
    async fn a_flood_reaches_a_partner_only_in_the_area_it_says_it_is_in() {
        let mut in_britain = at_home("G8BPQ", "G8BPQ.GBR.EU");
        in_britain.ha_patterns = vec!["WW".into()];
        let mut in_america = at_home("W1AW", "W1AW.CT.USA.NA");
        in_america.ha_patterns = vec!["WW".into()];
        let mut nowhere = make_partner("VK2DOT");
        nowhere.ha_patterns = vec!["WW".into()];
        let partners = vec![in_britain, in_america, nowhere];
        let routes = routing_to(&partners, here("GB7XXX.GBR.EU"));

        assert_eq!(
            sent(&routes, &bulletin("EU")).await,
            ["G8BPQ"],
            "a bulletin for Europe is for the partners in Europe, and a \
             partner that says nowhere it is is in no part of it"
        );
        assert_eq!(
            sent(&routes, &bulletin("WW")).await,
            ["G8BPQ", "W1AW", "VK2DOT"],
            "what is for the whole world is for every partner in it"
        );
    }

    #[tokio::test]
    async fn a_flooded_bulletin_needs_a_route_that_holds_the_whole_area() {
        let mut narrow = at_home("G8BPQ", "G8BPQ.GBR.EU");
        narrow.ha_patterns = vec!["GBR.EU".into()];
        let mut wide = at_home("GB7XXX", "GB7XXX.GBR.EU");
        wide.ha_patterns = vec!["EU".into()];
        let partners = vec![narrow, wide];
        let routes = routing_to(&partners, here("GB7YYY.GBR.EU"));

        assert_eq!(
            sent(&routes, &bulletin("EU")).await,
            ["GB7XXX"],
            "a route for Britain does not hold a bulletin for Europe"
        );
        assert_eq!(sent(&routes, &bulletin("GBR.EU")).await, ["G8BPQ", "GB7XXX"]);
    }

    #[tokio::test]
    async fn a_directed_message_goes_by_the_call_then_the_bbs_then_the_deepest_route() {
        let mut by_call = make_partner("G8BPQ");
        by_call.to_calls = vec![recipient("N7LEM")];
        let mut by_bbs = make_partner("W1AW");
        by_bbs.at_calls = vec!["VK2DOT".parse().unwrap()];
        let mut shallow = make_partner("DB0FOO");
        shallow.ha_patterns_personal = vec!["OC".into()];
        let mut deep = make_partner("VK3XX");
        deep.ha_patterns_personal = vec!["AUS.OC".into()];
        let partners = vec![by_call, by_bbs, shallow, deep];
        let routes = routing_to(&partners, here("W1AW.CT.USA.NA"));

        assert_eq!(
            sent(&routes, &personal("N7LEM", "VK2DOT.NSW.AUS")).await,
            ["G8BPQ"],
            "the call it is for comes first"
        );
        assert_eq!(
            sent(&routes, &personal("VK2ABC", "VK2DOT.NSW.AUS")).await,
            ["W1AW"],
            "then the BBS it is at"
        );
        assert_eq!(
            sent(&routes, &personal("VK2ABC", "VK5ZZZ.SA.AUS")).await,
            ["VK3XX"],
            "then the route that holds the most of its address"
        );
        assert_eq!(
            sent(&routes, &personal("VK2ABC", "ZL1ABC.NZL")).await,
            ["DB0FOO"],
            "New Zealand is in Oceania but not in Australia"
        );
        assert!(sent(&routes, &personal("VK2ABC", "W1XYZ.MA.USA")).await.is_empty());
    }

    #[tokio::test]
    async fn a_personal_message_goes_to_every_deepest_route_when_the_operator_says_so() {
        let mut one = make_partner("VK3XX");
        one.ha_patterns_personal = vec!["AUS.OC".into()];
        let mut two = make_partner("VK5YY");
        two.ha_patterns_personal = vec!["AUS.OC".into()];
        let partners = vec![one, two];
        let msg = personal("VK2ABC", "VK2DOT.NSW.AUS");

        let routes = routing_to(&partners, here("W1AW.CT.USA.NA"));
        assert_eq!(sent(&routes, &msg).await, ["VK3XX"], "the first of them");

        let routes = routing_to(
            &partners,
            MailConfig { forward_personal_to_many: true, ..here("W1AW.CT.USA.NA") },
        );
        assert_eq!(sent(&routes, &msg).await, ["VK3XX", "VK5YY"]);
    }

    #[tokio::test]
    async fn traffic_goes_to_one_partner_even_when_personal_messages_go_to_many() {
        let mut one = make_partner("VK3XX");
        one.ha_patterns_personal = vec!["AUS.OC".into()];
        let mut two = make_partner("VK5YY");
        two.ha_patterns_personal = vec!["AUS.OC".into()];
        let routes = routing_to(
            &[one, two],
            MailConfig { forward_personal_to_many: true, ..here("W1AW.CT.USA.NA") },
        );
        let traffic = make_header(message::Type::Traffic, "N7LEM", "VK2ABC", "VK2DOT.NSW.AUS");
        assert_eq!(sent(&routes, &traffic).await, ["VK3XX"]);
    }

    #[tokio::test]
    async fn the_first_of_two_equally_long_wildcards_wins() {
        let mut first = make_partner("G8BPQ");
        first.at_calls = vec!["VK*".parse().unwrap()];
        let mut second = make_partner("VK3XX");
        second.at_calls = vec!["VK*".parse().unwrap()];
        let routes = routing_to(&[first, second], here("W1AW.CT.USA.NA"));
        assert_eq!(sent(&routes, &personal("VK2ABC", "VK2DOT.NSW.AUS")).await, ["G8BPQ"]);
    }

    #[tokio::test]
    async fn a_wildcarded_bbs_is_the_last_word_and_the_longest_wins() {
        let mut short = make_partner("G8BPQ");
        short.at_calls = vec!["VK*".parse().unwrap()];
        let mut long = make_partner("VK3XX");
        long.at_calls = vec!["VK2*".parse().unwrap()];
        let partners = vec![short, long];
        let routes = routing_to(&partners, here("W1AW.CT.USA.NA"));

        assert_eq!(sent(&routes, &personal("VK2ABC", "VK2DOT.NSW.AUS")).await, ["VK3XX"]);
        assert_eq!(sent(&routes, &personal("VK5ABC", "VK5ZZZ.SA.AUS")).await, ["G8BPQ"]);
        assert!(sent(&routes, &personal("W1XYZ", "W1AW.CT.USA")).await.is_empty());
        assert_eq!(
            sent(&routes, &bulletin("VK2DOT.NSW.AUS")).await,
            ["VK3XX"],
            "a bulletin no partner takes falls back the same way"
        );
    }

    #[tokio::test]
    async fn a_bulletin_with_no_bbs_goes_only_where_a_call_says() {
        let mut named = make_partner("G8BPQ");
        named.to_calls = vec![recipient("ALL")];
        let mut in_europe = at_home("DB0FOO", "DB0FOO.DEU.EU");
        in_europe.ha_patterns = vec!["WW".into()];
        let partners = vec![named, in_europe];
        let routes = routing_to(&partners, here("GB7XXX.GBR.EU"));

        assert_eq!(
            sent(&routes, &bulletin("")).await,
            ["G8BPQ"],
            "an address the message does not have says nothing of where it goes"
        );
    }

    #[tokio::test]
    async fn a_partner_that_takes_personal_messages_only_takes_no_bulletin() {
        let mut only = at_home("G8BPQ", "G8BPQ.GBR.EU");
        only.personal_only = true;
        only.ha_patterns = vec!["WW".into()];
        only.ha_patterns_personal = vec!["WW".into()];
        only.to_calls = vec![recipient("ALL")];
        let partners = vec![only];
        let routes = routing_to(&partners, here("GB7XXX.GBR.EU"));

        assert!(sent(&routes, &bulletin("EU")).await.is_empty());
        assert!(sent(&routes, &bulletin("DEU.EU")).await.is_empty());
        assert_eq!(sent(&routes, &personal("N7LEM", "W1AW.CT.USA")).await, ["G8BPQ"]);
    }

    fn at_n7lem(partners: &[ForwardRemoteConfig]) -> Routes {
        let mail = MailConfig { forward_remotes: partners.to_vec(), ..here("N7LEM.CT.USA.NOAM") };
        Routes::new(&mail, id("N7LEM-1"), None)
    }

    fn takes_the_world(call: &str) -> ForwardRemoteConfig {
        ForwardRemoteConfig { ha_patterns: vec!["WW".into()], ..make_partner(call) }
    }

    #[tokio::test]
    async fn a_personal_message_at_our_hierarchical_address_goes_to_no_partner() {
        let routes = at_n7lem(&[takes_the_world("VK2DOT")]);

        assert!(sent(&routes, &personal("KZ2X", "N7LEM.CT.USA.NOAM")).await.is_empty());
        assert_eq!(sent(&routes, &personal("KZ2X", "W1AW.CT.USA.NOAM")).await, ["VK2DOT"]);
    }

    #[tokio::test]
    async fn a_personal_message_at_our_bare_callsign_goes_to_no_partner() {
        let by_call =
            ForwardRemoteConfig { to_calls: vec![recipient("KZ2X")], ..make_partner("W1AW") };
        let by_start =
            ForwardRemoteConfig { at_calls: vec!["N*".parse().unwrap()], ..make_partner("VK2DOT") };
        let routes = at_n7lem(&[by_call, by_start]);

        assert!(sent(&routes, &personal("KZ2X", "N7LEM")).await.is_empty());
        assert_eq!(sent(&routes, &personal("KZ2X", "N1AA")).await, ["W1AW"]);
        assert_eq!(sent(&routes, &personal("K1ABC", "N1AA")).await, ["VK2DOT"]);
    }

    #[tokio::test]
    async fn a_message_at_our_callsign_with_an_ssid_goes_to_no_partner() {
        let routes = at_n7lem(&[takes_the_world("VK2DOT")]);

        assert!(sent(&routes, &personal("KZ2X", "N7LEM-1.CT.USA.NOAM")).await.is_empty());
        assert!(sent(&routes, &personal("KZ2X", "N7LEM-7.CT.USA.NOAM")).await.is_empty());
    }

    #[tokio::test]
    async fn a_message_at_our_callsign_in_another_area_goes_to_no_partner() {
        let routes = at_n7lem(&[takes_the_world("VK2DOT")]);

        assert!(sent(&routes, &personal("KZ2X", "N7LEM.NSW.AUS.OC")).await.is_empty());
    }

    #[tokio::test]
    async fn traffic_at_our_hierarchical_address_goes_to_no_partner() {
        let routes = at_n7lem(&[takes_the_world("VK2DOT")]);
        let traffic = |at: &str| make_header(message::Type::Traffic, "K1ABC", "06111", at);

        assert!(sent(&routes, &traffic("N7LEM.CT.USA.NOAM")).await.is_empty());
        assert_eq!(sent(&routes, &traffic("W1AW.CT.USA.NOAM")).await, ["VK2DOT"]);
    }

    #[tokio::test]
    async fn a_bulletin_at_our_bbs_goes_to_no_partner() {
        let partner =
            ForwardRemoteConfig { to_calls: vec![recipient("ALL")], ..takes_the_world("VK2DOT") };
        let routes = at_n7lem(&[partner]);

        assert!(sent(&routes, &bulletin("N7LEM")).await.is_empty());
        assert!(sent(&routes, &bulletin("N7LEM.CT.USA.NOAM")).await.is_empty());
        assert!(sent(&routes, &bulletin("N7LEM.NSW.AUS.OC")).await.is_empty());
        assert_eq!(sent(&routes, &bulletin("CT.USA.NOAM")).await, ["VK2DOT"]);
    }

    #[tokio::test]
    async fn a_message_for_a_user_whose_home_bbs_is_ours_goes_to_no_partner() {
        let profiles = make_profile_store();
        at_home_at(&profiles, "N7LEM.CT.USA.NOAM").await;
        let routes = at_n7lem(&[takes_the_world("VK2DOT")]);
        let msg = make_header(message::Type::Personal, "K1ABC", "N7LEM", "");

        let result = routes.for_message(msg.msg_type, &msg.dst, &profiles, None).await.unwrap();

        assert_eq!(result, vec![]);
    }

    mod laws {
        use super::*;
        use proptest::prelude::*;
        use std::sync::LazyLock;
        use tokio::runtime::Runtime;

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
            prop::sample::select(STATIONS).prop_map(|s| s.parse::<station::Id>().unwrap())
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
                        to_calls: to.iter().map(|&c| recipient(c)).collect(),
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

        fn mail() -> impl Strategy<Value = MailConfig> {
            (
                prop::collection::vec(partner(), 0..6),
                prop::option::of(prop::sample::select(AREAS)),
                prop::sample::select(vec![Continents::TwoLetter, Continents::FourLetter]),
                any::<bool>(),
            )
                .prop_map(|(partners, here, continents, many)| MailConfig {
                    forward_remotes: partners,
                    hierarchical_address: here.and_then(|h| Address::of_route(h, continents)),
                    continents,
                    forward_personal_to_many: many,
                    ..MailConfig::default()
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
            fn best_partner(&self, dst: &BStr, among: &[station::Id]) -> Option<station::Id> {
                among.get(dst.len() % among.len().max(1)).cloned()
            }
        }

        static USERD: LazyLock<(Runtime, profile::Handle)> = LazyLock::new(|| {
            let runtime = Runtime::new().unwrap();
            let profiles = runtime.block_on(async { make_profile_store() });
            (runtime, profiles)
        });

        fn routed(
            mail: &MailConfig,
            local: station::Id,
            msg: &message::Header,
            history: bool,
        ) -> Vec<station::Id> {
            let history: Option<&dyn History> = if history { Some(&Picks) } else { None };
            let (runtime, profiles) = &*USERD;
            let routes = Routes::new(mail, local, None);
            runtime.block_on(routes.for_message(msg.msg_type, &msg.dst, profiles, history)).unwrap()
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn routing_never_chooses_the_local_station(
                mail in mail(),
                local in station(),
                msg in header(),
                history in any::<bool>(),
            ) {
                let chosen = routed(&mail, local, &msg, history);
                prop_assert!(
                    !chosen.contains(&local),
                    "{chosen:?} includes {local}"
                );
            }

            #[test]
            fn a_message_at_the_local_bbs_goes_to_no_partner(
                mail in mail(),
                local in station(),
                area in prop::sample::select(vec!["", "-7", ".WW", ".CT.USA", ".NSW.AUS.OC"]),
                to in prop::sample::select(CALLS),
                msg in header(),
                history in any::<bool>(),
            ) {
                let at = format!("{}{area}", local.callsign());
                let msg = make_header(msg.msg_type, "KD8XYZ", to, &at);
                prop_assert_eq!(routed(&mail, local, &msg, history), vec![]);
            }

            #[test]
            fn routing_never_floods_personal_mail(
                mail in mail(),
                local in station(),
                msg in header(),
                history in any::<bool>(),
            ) {
                let mail = MailConfig { forward_personal_to_many: false, ..mail };
                let chosen = routed(&mail, local, &msg, history);
                if msg.msg_type != message::Type::Bulletin {
                    prop_assert!(chosen.len() <= 1, "{chosen:?}");
                }
            }

            #[test]
            fn routing_gives_the_same_answer_for_equal_inputs(
                mail in mail(),
                local in station(),
                msg in header(),
                history in any::<bool>(),
            ) {
                let first = routed(&mail, local, &msg, history);
                let again = routed(&mail.clone(), local, &msg.clone(), history);
                prop_assert_eq!(first, again);
            }
        }
    }
}
