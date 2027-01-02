// SPDX-License-Identifier: ISC

pub mod discovery;
pub mod peer;
pub mod polls;
pub mod routes;
pub mod through;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permits {
    pub new_routes: bool,
    pub lower_costs: bool,
}
