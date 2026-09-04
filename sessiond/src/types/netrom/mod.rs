// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! NET/ROM types surviving in the session server: node aliases
//! and route quality.

pub mod alias;
pub mod routing;

pub use alias::Alias;
