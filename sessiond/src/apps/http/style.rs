// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Shared base CSS for the web UI.
//!
//! Provides the common stylesheet rules used by all HTML page modules.
//! Each module concatenates its own `EXTRA_CSS` for module-specific rules.

/// Base CSS rules shared across all page modules.
pub(crate) const BASE_CSS: &str = r#"
body { font-family: monospace; margin: 20px; background: #f5f5f5; }
h1 { color: #333; }
h2 { color: #555; }
a { color: #0066cc; text-decoration: none; }
a:hover { text-decoration: underline; }
table { border-collapse: collapse; margin: 10px 0; }
th, td { padding: 4px 12px; text-align: left; border: 1px solid #ccc; }
th { background: #e0e0e0; }
tr:nth-child(even) { background: #f0f0f0; }
.nav { margin-bottom: 20px; padding: 10px; background: #ddd; }
.nav a { margin-right: 15px; font-weight: bold; }
"#;
