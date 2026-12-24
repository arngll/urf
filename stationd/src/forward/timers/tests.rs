// SPDX-License-Identifier: ISC

use urf::config::TimeBand;

use super::*;

fn id(s: &str) -> station::Id {
    station::Id::parse(s).unwrap()
}

fn make_partner(call: &str, interval_secs: u64) -> ForwardRemoteConfig {
    ForwardRemoteConfig {
        fwd_interval: Some(Duration::from_secs(interval_secs)),
        ..ForwardRemoteConfig::new(id(call))
    }
}

fn ts(secs: i64) -> Timestamp {
    Timestamp::from_second(secs).unwrap()
}

#[test]
fn timer_countdown() {
    let partners = vec![make_partner("W1AW", 120), make_partner("VK2DOT", 60)];
    let mut timers = Timers::new(partners);

    // After 30s, nothing fires
    let ready = timers.timer_tick(Duration::from_secs(30), ts(0));
    assert!(ready.is_empty());

    // After another 30s (total 60s), VK2DOT fires
    let ready = timers.timer_tick(Duration::from_secs(30), ts(0));
    assert_eq!(ready, vec![id("VK2DOT")]);

    // After another 60s (total 120s), both fire (VK2DOT again, W1AW first time)
    let ready = timers.timer_tick(Duration::from_secs(60), ts(0));
    assert_eq!(ready, vec![id("W1AW"), id("VK2DOT")]);
}

#[test]
fn a_partner_is_called_only_inside_its_time_bands() {
    let mut partner = make_partner("W1AW", 60);
    partner.fwd_times = vec![TimeBand::parse("0800-1000").unwrap()];
    let mut timers = Timers::new(vec![partner]);
    let at = |hhmm: &str| format!("2026-09-17T{hhmm}:00Z").parse::<Timestamp>().unwrap();

    assert_eq!(timers.timer_tick(Duration::from_secs(60), at("07:59")), Vec::<station::Id>::new());
    assert_eq!(timers.timer_tick(Duration::from_secs(60), at("08:00")), vec![id("W1AW")]);
    assert_eq!(timers.timer_tick(Duration::from_secs(60), at("10:00")), vec![id("W1AW")]);
    assert_eq!(timers.timer_tick(Duration::from_secs(60), at("10:01")), Vec::<station::Id>::new());
}

#[test]
fn a_time_band_may_pass_midnight() {
    let mut partner = make_partner("W1AW", 60);
    partner.fwd_times = vec![TimeBand::parse("2200-0200").unwrap()];
    let mut timers = Timers::new(vec![partner]);
    let at = |hhmm: &str| format!("2026-09-17T{hhmm}:00Z").parse::<Timestamp>().unwrap();

    assert_eq!(timers.timer_tick(Duration::from_secs(60), at("23:00")), vec![id("W1AW")]);
    assert_eq!(timers.timer_tick(Duration::from_secs(60), at("01:30")), vec![id("W1AW")]);
    assert_eq!(timers.timer_tick(Duration::from_secs(60), at("12:00")), Vec::<station::Id>::new());
}

#[test]
fn a_disabled_partner_is_never_due() {
    let partner = ForwardRemoteConfig { enabled: false, ..make_partner("W1AW", 60) };
    let mut timers = Timers::new(vec![partner]);

    assert_eq!(timers.timer_tick(Duration::from_secs(60), ts(0)), Vec::<station::Id>::new());
}
