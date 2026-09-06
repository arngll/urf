//! NET/ROM routing table.
//!
//! Maintains a destination list (known nodes, each with up to 3 routes
//! sorted by quality) and a neighbor list (directly-connected nodes with
//! path quality).  Updated from NODES broadcast UI frames.
//!
//! Quality calculation: `[(broadcast_quality * path_quality) + 128] / 256`.
//! This reduces quality multiplicatively at each hop.

use std::collections::HashMap;

use crate::station;

use super::header::NodeAddress;

/// Maximum routes stored per destination.
const MAX_ROUTES_PER_DEST: usize = 3;

/// A route to a destination via a specific neighbor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// The neighbor node this route goes through.
    pub(crate) neighbor: station::Id,
    /// Route quality (0-255, higher is better).
    pub(crate) quality: u8,
    /// Obsolescence counter — decremented periodically, route purged at 0.
    pub(crate) obsolescence: u8,
}

/// A destination node with its known routes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    /// The destination node's callsign+alias.
    pub(crate) node_call: station::Id,
    /// Node alias (up to 6 chars, e.g., "MELB").
    pub(crate) alias: [u8; 6],
    /// Routes to this destination, sorted by quality (best first).
    pub(crate) routes: Vec<Route>,
}

/// A directly-connected neighbor node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Neighbor {
    /// The neighbor's station ID.
    pub(crate) id: station::Id,
    /// Path quality to this neighbor (0-255).
    pub(crate) quality: u8,
}

/// NET/ROM routing table.
#[derive(Debug, Clone)]
pub struct RoutingTable {
    /// Our node's station ID.
    our_id: station::Id,
    /// Known destinations, keyed by destination callsign.
    destinations: HashMap<station::Id, Destination>,
    /// Directly-connected neighbors, keyed by neighbor callsign.
    neighbors: HashMap<station::Id, Neighbor>,
    /// Initial obsolescence count for new routes.
    obsolescence_init: u8,
    /// Maximum number of destinations.
    max_destinations: usize,
}

/// A single destination entry in a NODES broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodesEntry {
    /// Destination callsign.
    pub(crate) destination: station::Id,
    /// Node alias.
    pub(crate) alias: [u8; 6],
    /// Best neighbor for this destination.
    pub(crate) best_neighbor: station::Id,
    /// Quality via that neighbor.
    pub(crate) quality: u8,
}

/// NODES broadcast entry size: 7 (dest) + 6 (alias) + 7 (neighbor) + 1 (quality).
const NODES_ENTRY_SIZE: usize = 21;

impl NodesEntry {
    /// Parse NODES broadcast payload into entries.
    ///
    /// The payload is a sequence of 21-byte entries (after the "FF" signature
    /// byte and sending node's callsign, which are handled by the caller).
    pub fn parse_broadcast(payload: &[u8]) -> Vec<NodesEntry> {
        let mut entries = Vec::new();
        let mut pos = 0;
        while pos + NODES_ENTRY_SIZE <= payload.len() {
            let chunk = &payload[pos..pos + NODES_ENTRY_SIZE];
            if let (Ok(dest), Ok(neighbor)) = (
                NodeAddress::parse(chunk[0..7].try_into().unwrap()),
                NodeAddress::parse(chunk[13..20].try_into().unwrap()),
            ) {
                let mut alias = [b' '; 6];
                alias.copy_from_slice(&chunk[7..13]);
                entries.push(NodesEntry {
                    destination: dest.id(),
                    alias,
                    best_neighbor: neighbor.id(),
                    quality: chunk[20],
                });
            }
            pos += NODES_ENTRY_SIZE;
        }
        entries
    }

    /// Encode a NODES broadcast entry to 21 bytes.
    pub fn encode(&self) -> [u8; NODES_ENTRY_SIZE] {
        let mut out = [0u8; NODES_ENTRY_SIZE];
        let dest = NodeAddress {
            id: self.destination,
        };
        let neighbor = NodeAddress {
            id: self.best_neighbor,
        };
        out[0..7].copy_from_slice(&dest.encode());
        out[7..13].copy_from_slice(&self.alias);
        out[13..20].copy_from_slice(&neighbor.encode());
        out[20] = self.quality;
        out
    }
}

impl RoutingTable {
    /// Create an empty routing table.
    pub fn new(our_id: station::Id, obsolescence_init: u8, max_destinations: usize) -> Self {
        Self {
            our_id,
            destinations: HashMap::new(),
            neighbors: HashMap::new(),
            obsolescence_init,
            max_destinations,
        }
    }

    /// Register a directly-connected neighbor.
    pub fn add_neighbor(&mut self, id: station::Id, quality: u8) {
        self.neighbors.insert(id, Neighbor { id, quality });
    }

    /// Remove a neighbor and all routes through it.
    pub fn remove_neighbor(&mut self, id: &station::Id) {
        self.neighbors.remove(id);
        for dest in self.destinations.values_mut() {
            dest.routes.retain(|r| r.neighbor != *id);
        }
        self.destinations.retain(|_, d| !d.routes.is_empty());
    }

    /// Calculate quality for a route through a neighbor.
    ///
    /// `[(broadcast_quality * path_quality) + 128] / 256`
    pub fn calculate_quality(broadcast_quality: u8, path_quality: u8) -> u8 {
        ((broadcast_quality as u16 * path_quality as u16 + 128) / 256) as u8
    }

    /// Process a NODES broadcast from a neighbor.
    ///
    /// `sender` is the neighbor who sent the broadcast.
    /// `entries` are the destination entries in the broadcast.
    pub fn update_from_broadcast(&mut self, sender: &station::Id, entries: &[NodesEntry]) {
        let path_quality = match self.neighbors.get(sender) {
            Some(n) => n.quality,
            None => return, // Not a known neighbor — ignore.
        };

        for entry in entries {
            // Trivial loop detection: skip routes to ourselves.
            if entry.destination == self.our_id {
                continue;
            }
            // Skip zero-quality entries.
            if entry.quality == 0 {
                // Quality 0 means the sender is withdrawing this route.
                if let Some(dest) = self.destinations.get_mut(&entry.destination) {
                    dest.routes.retain(|r| r.neighbor != *sender);
                    if dest.routes.is_empty() {
                        self.destinations.remove(&entry.destination);
                    }
                }
                continue;
            }

            let quality = Self::calculate_quality(entry.quality, path_quality);
            if quality == 0 {
                continue;
            }

            let dest = self
                .destinations
                .entry(entry.destination)
                .or_insert_with(|| Destination {
                    node_call: entry.destination,
                    alias: entry.alias,
                    routes: Vec::new(),
                });

            // Update alias from most recent broadcast.
            dest.alias = entry.alias;

            // Update or insert route via this sender.
            if let Some(existing) = dest.routes.iter_mut().find(|r| r.neighbor == *sender) {
                existing.quality = quality;
                existing.obsolescence = self.obsolescence_init;
            } else if dest.routes.len() < MAX_ROUTES_PER_DEST {
                dest.routes.push(Route {
                    neighbor: *sender,
                    quality,
                    obsolescence: self.obsolescence_init,
                });
            } else if let Some(worst) = dest
                .routes
                .iter_mut()
                .min_by_key(|r| r.quality)
                .filter(|w| quality > w.quality)
            {
                *worst = Route {
                    neighbor: *sender,
                    quality,
                    obsolescence: self.obsolescence_init,
                };
            }

            // Keep sorted by quality (best first).
            dest.routes.sort_by_key(|r| std::cmp::Reverse(r.quality));
        }

        // Enforce max destinations.
        while self.destinations.len() > self.max_destinations {
            // Remove destination with lowest best-route quality.
            if let Some((&worst_id, _)) = self
                .destinations
                .iter()
                .min_by_key(|(_, d)| d.routes.first().map_or(0, |r| r.quality))
            {
                self.destinations.remove(&worst_id);
            } else {
                break;
            }
        }
    }

    /// Find the best route to a destination.
    pub fn find_route(&self, destination: &station::Id) -> Option<&Route> {
        self.destinations
            .get(destination)
            .and_then(|d| d.routes.first())
    }

    /// Age all routes: decrement obsolescence, purge zeros.
    pub fn age_routes(&mut self) {
        for dest in self.destinations.values_mut() {
            for route in &mut dest.routes {
                route.obsolescence = route.obsolescence.saturating_sub(1);
            }
            dest.routes.retain(|r| r.obsolescence > 0);
        }
        self.destinations.retain(|_, d| !d.routes.is_empty());
    }

    /// Generate NODES broadcast entries (best route per destination).
    ///
    /// Quality-zero routes are excluded.
    pub fn generate_broadcast(&self) -> Vec<NodesEntry> {
        self.destinations
            .values()
            .filter_map(|dest| {
                let best = dest.routes.first()?;
                if best.quality == 0 {
                    return None;
                }
                Some(NodesEntry {
                    destination: dest.node_call,
                    alias: dest.alias,
                    best_neighbor: best.neighbor,
                    quality: best.quality,
                })
            })
            .collect()
    }

    /// Number of known destinations.
    pub fn destination_count(&self) -> usize {
        self.destinations.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> station::Id {
        station::Id::try_from(s).unwrap()
    }

    fn alias(s: &str) -> [u8; 6] {
        let mut a = [b' '; 6];
        for (i, b) in s.bytes().take(6).enumerate() {
            a[i] = b;
        }
        a
    }

    #[test]
    fn quality_calculation() {
        // [(200 * 192) + 128] / 256 = 150.
        assert_eq!(RoutingTable::calculate_quality(200, 192), 150);
        // [(255 * 255) + 128] / 256 = 254.
        assert_eq!(RoutingTable::calculate_quality(255, 255), 254);
        // [(1 * 1) + 128] / 256 = 0.
        assert_eq!(RoutingTable::calculate_quality(1, 1), 0);
    }

    #[test]
    fn add_route_from_broadcast() {
        let mut rt = RoutingTable::new(id("NJ7P"), 6, 200);
        rt.add_neighbor(id("N7LEM"), 192);

        let entries = vec![NodesEntry {
            destination: id("VK3XX"),
            alias: alias("MELB"),
            best_neighbor: id("VK3XX"),
            quality: 200,
        }];
        rt.update_from_broadcast(&id("N7LEM"), &entries);

        let route = rt.find_route(&id("VK3XX")).unwrap();
        assert_eq!(route.neighbor, id("N7LEM"));
        assert_eq!(route.quality, RoutingTable::calculate_quality(200, 192));
        assert_eq!(route.obsolescence, 6);
    }

    #[test]
    fn loop_detection() {
        let mut rt = RoutingTable::new(id("NJ7P"), 6, 200);
        rt.add_neighbor(id("N7LEM"), 192);

        // Broadcast advertising a route to ourselves — should be ignored.
        let entries = vec![NodesEntry {
            destination: id("NJ7P"),
            alias: alias("HOME"),
            best_neighbor: id("NJ7P"),
            quality: 255,
        }];
        rt.update_from_broadcast(&id("N7LEM"), &entries);
        assert!(rt.find_route(&id("NJ7P")).is_none());
    }

    #[test]
    fn max_three_routes() {
        let mut rt = RoutingTable::new(id("NJ7P"), 6, 200);
        for i in 0..4 {
            let neighbor = station::Id::try_from(format!("N{i}X").as_str()).unwrap();
            rt.add_neighbor(neighbor, 200);
            rt.update_from_broadcast(
                &neighbor,
                &[NodesEntry {
                    destination: id("VK3XX"),
                    alias: alias("MELB"),
                    best_neighbor: id("VK3XX"),
                    quality: 100 + i as u8 * 10,
                }],
            );
        }

        let dest = rt.destinations.get(&id("VK3XX")).unwrap();
        assert_eq!(dest.routes.len(), 3);
        // Best quality first.
        assert!(dest.routes[0].quality >= dest.routes[1].quality);
        assert!(dest.routes[1].quality >= dest.routes[2].quality);
    }

    #[test]
    fn zero_quality_withdraws_route() {
        let mut rt = RoutingTable::new(id("NJ7P"), 6, 200);
        rt.add_neighbor(id("N7LEM"), 192);

        // Add route.
        rt.update_from_broadcast(
            &id("N7LEM"),
            &[NodesEntry {
                destination: id("VK3XX"),
                alias: alias("MELB"),
                best_neighbor: id("VK3XX"),
                quality: 200,
            }],
        );
        assert!(rt.find_route(&id("VK3XX")).is_some());

        // Withdraw with quality 0.
        rt.update_from_broadcast(
            &id("N7LEM"),
            &[NodesEntry {
                destination: id("VK3XX"),
                alias: alias("MELB"),
                best_neighbor: id("VK3XX"),
                quality: 0,
            }],
        );
        assert!(rt.find_route(&id("VK3XX")).is_none());
    }

    #[test]
    fn age_routes_purges() {
        let mut rt = RoutingTable::new(id("NJ7P"), 2, 200);
        rt.add_neighbor(id("N7LEM"), 192);
        rt.update_from_broadcast(
            &id("N7LEM"),
            &[NodesEntry {
                destination: id("VK3XX"),
                alias: alias("MELB"),
                best_neighbor: id("VK3XX"),
                quality: 200,
            }],
        );

        rt.age_routes(); // obsolescence: 2 → 1.
        assert!(rt.find_route(&id("VK3XX")).is_some());

        rt.age_routes(); // obsolescence: 1 → 0, purged.
        assert!(rt.find_route(&id("VK3XX")).is_none());
    }

    #[test]
    fn generate_broadcast_entries() {
        let mut rt = RoutingTable::new(id("NJ7P"), 6, 200);
        rt.add_neighbor(id("N7LEM"), 192);
        rt.update_from_broadcast(
            &id("N7LEM"),
            &[
                NodesEntry {
                    destination: id("VK3XX"),
                    alias: alias("MELB"),
                    best_neighbor: id("VK3XX"),
                    quality: 200,
                },
                NodesEntry {
                    destination: id("VK2ABC"),
                    alias: alias("SYD"),
                    best_neighbor: id("VK2ABC"),
                    quality: 150,
                },
            ],
        );

        let broadcast = rt.generate_broadcast();
        assert_eq!(broadcast.len(), 2);
    }

    #[test]
    fn unknown_sender_ignored() {
        let mut rt = RoutingTable::new(id("NJ7P"), 6, 200);
        // No neighbor registered for N7LEM.
        rt.update_from_broadcast(
            &id("N7LEM"),
            &[NodesEntry {
                destination: id("VK3XX"),
                alias: alias("MELB"),
                best_neighbor: id("VK3XX"),
                quality: 200,
            }],
        );
        assert_eq!(rt.destination_count(), 0);
    }

    // --- age_routes with mixed obsolescence ---

    #[test]
    fn age_routes_mixed_obsolescence() {
        let mut rt = RoutingTable::new(id("NJ7P"), 6, 200);
        rt.add_neighbor(id("N7LEM"), 192);
        rt.add_neighbor(id("VK2ABC"), 192);

        // Add two routes to the same destination via different neighbors.
        rt.update_from_broadcast(
            &id("N7LEM"),
            &[NodesEntry {
                destination: id("VK3XX"),
                alias: alias("MELB"),
                best_neighbor: id("VK3XX"),
                quality: 200,
            }],
        );
        // Second route, same destination, different neighbor.
        rt.update_from_broadcast(
            &id("VK2ABC"),
            &[NodesEntry {
                destination: id("VK3XX"),
                alias: alias("MELB"),
                best_neighbor: id("VK3XX"),
                quality: 150,
            }],
        );
        assert_eq!(rt.destinations.get(&id("VK3XX")).unwrap().routes.len(), 2);

        // Age 5 times → both routes go from 6 to 1.
        for _ in 0..5 {
            rt.age_routes();
        }
        assert_eq!(rt.destinations.get(&id("VK3XX")).unwrap().routes.len(), 2);

        // Now refresh route via N7LEM (obsolescence back to 6).
        rt.update_from_broadcast(
            &id("N7LEM"),
            &[NodesEntry {
                destination: id("VK3XX"),
                alias: alias("MELB"),
                best_neighbor: id("VK3XX"),
                quality: 200,
            }],
        );

        // Age once more → VK2ABC route goes 1→0 (purged), N7LEM goes 6→5 (survives).
        rt.age_routes();
        let dest = rt.destinations.get(&id("VK3XX")).unwrap();
        assert_eq!(dest.routes.len(), 1);
        assert_eq!(dest.routes[0].neighbor, id("N7LEM"));
    }

    // --- NODES broadcast roundtrip: generate → encode → parse → same routes ---

    #[test]
    fn nodes_broadcast_roundtrip() {
        let mut rt = RoutingTable::new(id("NJ7P"), 6, 200);
        rt.add_neighbor(id("N7LEM"), 192);
        rt.update_from_broadcast(
            &id("N7LEM"),
            &[
                NodesEntry {
                    destination: id("VK3XX"),
                    alias: alias("MELB"),
                    best_neighbor: id("VK3XX"),
                    quality: 200,
                },
                NodesEntry {
                    destination: id("VK2ABC"),
                    alias: alias("SYD"),
                    best_neighbor: id("VK2ABC"),
                    quality: 150,
                },
            ],
        );

        // Generate broadcast entries.
        let entries = rt.generate_broadcast();
        assert_eq!(entries.len(), 2);

        // Encode all entries into a byte buffer.
        let mut payload = Vec::new();
        for entry in &entries {
            payload.extend_from_slice(&entry.encode());
        }

        // Parse the byte buffer back into entries.
        let parsed = NodesEntry::parse_broadcast(&payload);
        assert_eq!(parsed.len(), entries.len());

        // Verify each parsed entry matches the original.
        for (original, decoded) in entries.iter().zip(parsed.iter()) {
            assert_eq!(original.destination, decoded.destination);
            assert_eq!(original.alias, decoded.alias);
            assert_eq!(original.best_neighbor, decoded.best_neighbor);
            assert_eq!(original.quality, decoded.quality);
        }
    }

    // --- remove_neighbor purges routes through that neighbor ---

    #[test]
    fn remove_neighbor_purges_routes() {
        let mut rt = RoutingTable::new(id("NJ7P"), 6, 200);
        rt.add_neighbor(id("N7LEM"), 192);
        rt.add_neighbor(id("VK2ABC"), 192);

        // Route to VK3XX via N7LEM.
        rt.update_from_broadcast(
            &id("N7LEM"),
            &[NodesEntry {
                destination: id("VK3XX"),
                alias: alias("MELB"),
                best_neighbor: id("VK3XX"),
                quality: 200,
            }],
        );
        // Route to VK3XX also via VK2ABC.
        rt.update_from_broadcast(
            &id("VK2ABC"),
            &[NodesEntry {
                destination: id("VK3XX"),
                alias: alias("MELB"),
                best_neighbor: id("VK3XX"),
                quality: 150,
            }],
        );
        assert_eq!(rt.destinations.get(&id("VK3XX")).unwrap().routes.len(), 2);

        // Route to W6AME only via N7LEM.
        rt.update_from_broadcast(
            &id("N7LEM"),
            &[NodesEntry {
                destination: id("W6AME"),
                alias: alias("SFBA"),
                best_neighbor: id("W6AME"),
                quality: 180,
            }],
        );
        assert!(rt.find_route(&id("W6AME")).is_some());

        // Remove N7LEM neighbor.
        rt.remove_neighbor(&id("N7LEM"));

        // VK3XX should still have 1 route (via VK2ABC).
        let dest = rt.destinations.get(&id("VK3XX")).unwrap();
        assert_eq!(dest.routes.len(), 1);
        assert_eq!(dest.routes[0].neighbor, id("VK2ABC"));

        // W6AME only had routes through N7LEM — destination removed entirely.
        assert!(rt.find_route(&id("W6AME")).is_none());
        assert_eq!(rt.destination_count(), 1);
    }
}
