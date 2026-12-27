// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::Duration;

use urf::netrom::Alias;
use urf::station;

use super::{Inp3Params, Interlink, Peer, Table, Via};
use crate::netrom::inp3::{Metric, Rif, Rip, RipOption};

pub(super) const LEAST_CHANGE_TOLD: Duration = Duration::from_millis(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum News {
    Worse,
    New,
    Better,
    Repeated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Everything,
    OurOwn,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Told {
    nodes: BTreeMap<station::Id, Said>,
    refresh: Option<Refresh>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Said {
    time: Duration,
    names: BTreeSet<Alias>,
    options: Vec<RipOption>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refresh {
    FromTheStart,
    After(station::Id, Alias),
}

struct Way<'a> {
    metric: Metric,
    names: Vec<Alias>,
    options: &'a [RipOption],
}

type Ways<'a> = BTreeMap<station::Id, Way<'a>>;

impl<P: Copy + Ord + fmt::Debug> Table<P> {
    pub fn refresh(&mut self, to: Via<P>) {
        if let Some(told) = self.interlink_to(to).and_then(|interlink| interlink.told.as_mut()) {
            told.refresh = Some(Refresh::FromTheStart);
        }
    }

    pub fn first_news(&self, to: Via<P>, news: News, scope: Scope) -> Option<News> {
        let inp3 = self.params.inp3?;
        let Interlink { peer, told } = self.neighbors.get(&to)?.inp3.as_ref()?;
        let told = told.as_ref()?;
        let ways = self.ways_for(to, *peer, scope);
        let differences = told.differences(&ways, inp3).map(|(kind, _)| kind);
        let repeated = told.refresh.map(|_| News::Repeated);
        differences.chain(repeated).filter(|kind| *kind <= news).min()
    }

    pub fn next_rif(&mut self, to: Via<P>, news: News, scope: Scope, paclen: usize) -> Option<Rif> {
        let inp3 = self.params.inp3?;
        let interlink = self.interlink_to(to)?;
        let peer = interlink.peer;
        let mut told = interlink.told.take()?;
        let rif = told.next_rif(&self.ways_for(to, peer, scope), news, inp3, paclen);
        self.interlink_to(to)?.told = Some(told);
        rif
    }

    fn ways_for(&self, to: Via<P>, peer: Peer, scope: Scope) -> Ways<'_> {
        let mut ways = self.our_own_ways();
        if scope == Scope::Everything {
            for d in self.destinations.values() {
                let best = d.best_inp3().filter(|best| best.via != to);
                let metric = best.map_or(Metric::Unreachable, |best| best.metric.a_hop_further());
                if within(peer, metric) && !self.is_our_own(d.id) {
                    let names = d.aliases().collect();
                    ways.entry(d.id).or_insert(Way { metric, names, options: &d.options });
                }
            }
        }
        ways.remove(&to.id);
        ways
    }

    fn our_own_ways(&self) -> Ways<'_> {
        let mut ways = Ways::new();
        let node = std::iter::once((self.params.node, self.alias()));
        for (address, alias) in node.chain(self.names().map(|(address, alias, _)| (address, alias)))
        {
            let ours = Way { metric: Metric::OWN, names: Vec::new(), options: &[] };
            let way = ways.entry(address).or_insert(ours);
            way.names.extend((!alias.is_blank()).then_some(alias));
        }
        ways
    }
}

impl Told {
    fn differences<'a>(
        &'a self,
        ways: &'a Ways<'_>,
        inp3: Inp3Params,
    ) -> impl Iterator<Item = (News, Rip)> + 'a {
        let gone = self.nodes.keys().filter(|node| !ways.contains_key(node)).map(|&node| {
            (News::Worse, Rip { node, metric: Metric::Unreachable, options: Vec::new() })
        });
        let there = ways.iter().flat_map(move |(&node, way)| {
            let (kind, names) = way.news_to(self.nodes.get(&node), inp3);
            let with_options = kind == News::New;
            names.into_iter().map(move |name| (kind, way.rip(node, name, with_options)))
        });
        gone.chain(there)
    }

    fn next_rif(
        &mut self,
        ways: &Ways<'_>,
        news: News,
        inp3: Inp3Params,
        paclen: usize,
    ) -> Option<Rif> {
        self.forget_names_given_up(ways);
        let mut due: Vec<(News, Rip)> = self
            .differences(ways, inp3)
            .filter(|(kind, rip)| *kind <= news && rip.fits(paclen))
            .collect();
        due.sort_by_key(|(kind, _)| *kind);
        let differences = due.len();
        let refresh = self.refresh.filter(|_| news == News::Repeated);
        let repeated = refresh.into_iter().flat_map(|refresh| refresh.rips(ways));
        let rif = Rif::filled(due.into_iter().map(|(_, rip)| rip).chain(repeated), paclen);
        let rips = rif.as_ref().map_or(&[][..], |rif| rif.rips.as_slice());
        if refresh.is_some() && rips.len() >= differences {
            self.refresh = rips[differences..]
                .last()
                .map(|last| Refresh::After(last.node, last.alias().unwrap_or(Alias::BLANK)));
        }
        rips.iter().for_each(|rip| self.said(rip));
        rif
    }

    fn forget_names_given_up(&mut self, ways: &Ways<'_>) {
        for (node, said) in &mut self.nodes {
            if let Some(way) = ways.get(node) {
                said.names.retain(|name| way.names.contains(name));
            }
        }
    }

    fn said(&mut self, rip: &Rip) {
        if rip.metric == Metric::Unreachable {
            self.nodes.remove(&rip.node);
            return;
        }
        let said = self.nodes.entry(rip.node).or_default();
        said.time = rip.metric.target_time();
        said.names.extend(rip.alias());
        let options = besides_alias(&rip.options);
        if !options.is_empty() {
            said.options = options;
        }
    }
}

impl Refresh {
    fn rips<'a>(self, ways: &'a Ways<'_>) -> impl Iterator<Item = Rip> + 'a {
        let from = match self {
            Self::FromTheStart => None,
            Self::After(node, _) => Some(node),
        };
        let left = ways.iter().filter(move |(node, _)| from.is_none_or(|from| **node >= from));
        left.flat_map(move |(&node, way)| {
            let names = way.names_or_blank();
            let said = match self {
                Self::After(at, name) if at == node => {
                    names.iter().position(|&known| known == name).map_or(0, |at| at + 1)
                }
                Self::After(..) | Self::FromTheStart => 0,
            };
            names.into_iter().skip(said).map(move |name| way.rip(node, name, true))
        })
    }
}

impl Way<'_> {
    fn names_or_blank(&self) -> Vec<Alias> {
        if self.names.is_empty() { vec![Alias::BLANK] } else { self.names.clone() }
    }

    fn news_to(&self, said: Option<&Said>, inp3: Inp3Params) -> (News, Vec<Alias>) {
        let mut names = self.names_or_blank();
        let Some(said) = said else {
            return (News::New, names);
        };
        let unsaid: Vec<Alias> =
            self.names.iter().filter(|name| !said.names.contains(name)).copied().collect();
        names.truncate(1);
        let time = self.metric.target_time();
        if is_worse(said.time, time, inp3) {
            (News::Worse, names)
        } else if !unsaid.is_empty() {
            (News::New, unsaid)
        } else if !self.options.is_empty() && self.options != said.options {
            (News::New, names)
        } else if is_better(said.time, time, inp3) {
            (News::Better, names)
        } else {
            (News::Better, Vec::new())
        }
    }

    fn rip(&self, node: station::Id, name: Alias, with_options: bool) -> Rip {
        let options = if with_options { self.options } else { &[] };
        let options = alias_option(name).into_iter().chain(options.iter().cloned()).collect();
        Rip { node, metric: self.metric, options }
    }
}

pub(super) fn alias_option(alias: Alias) -> Vec<RipOption> {
    if alias.is_blank() { Vec::new() } else { vec![RipOption::Alias(alias)] }
}

pub(super) fn besides_alias(options: &[RipOption]) -> Vec<RipOption> {
    options.iter().filter(|option| !matches!(option, RipOption::Alias(_))).cloned().collect()
}

fn is_worse(told: Duration, now: Duration, inp3: Inp3Params) -> bool {
    now.saturating_sub(told) >= LEAST_CHANGE_TOLD
        && now * 100 >= told * u32::from(inp3.negative_percent)
}

fn is_better(told: Duration, now: Duration, inp3: Inp3Params) -> bool {
    told.saturating_sub(now) >= LEAST_CHANGE_TOLD
        && now * 100 <= told * u32::from(inp3.positive_percent)
}

fn within(peer: Peer, metric: Metric) -> bool {
    let Metric::Reachable { time, hops } = metric else {
        return false;
    };
    peer.max_hops.is_none_or(|max| hops.get() <= max)
        && peer.max_time.is_none_or(|max| time.duration() <= max)
}
