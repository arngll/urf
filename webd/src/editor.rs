// SPDX-License-Identifier: ISC

//! Config file editor — web-based text editor for the node configuration file.
//!
//! Provides a simple textarea-based editor for the raw configuration file.
//! Uses maud compile-time templates with automatic escaping.
//! Requires sysop authentication.

use std::path::Path;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use maud::{Html, html};
use urf::station;
use urf_config::{ConfigError, parse_kdl_station_config};

use super::HttpState;
use super::auth::SysopAuth;
use super::file;
use super::layout;

// ---------------------------------------------------------------------------
// Page generators
// ---------------------------------------------------------------------------

/// Extra CSS for the editor page (beyond shared base).
const EXTRA_CSS: &str = r#"
textarea { width: 95%; font-family: monospace; font-size: 13px; padding: 8px; border: 1px solid #999; }
input[type="submit"] { margin-top: 10px; padding: 6px 20px; font-family: monospace; font-size: 14px; cursor: pointer; }
.msg { padding: 8px; margin: 8px 0; border: 1px solid #090; background: #dfd; }
.err { padding: 8px; margin: 8px 0; border: 1px solid #900; background: #fdd; }
"#;

/// Navigation bar for the editor page.
fn editor_nav(node_id: &station::Id) -> Html {
    html! {
        div.nav {
            strong { (node_id) " Config" }
            " | "
            a href="/" { "Home" }
            a href="/config/" { "Config Index" }
            a href="/config/editor" { "Editor" }
        }
    }
}

/// The result of a save or a load, as shown on the page.
#[derive(Clone, Copy)]
pub(crate) enum Notice<'a> {
    Saved(&'a str),
    Failed(&'a str),
}

/// Generate the editor page markup.
pub(crate) fn page_editor(
    node_id: &station::Id,
    config_path: &str,
    content: &str,
    notice: Option<Notice<'_>>,
) -> Html {
    let rows = content.lines().count().clamp(20, 50);

    let body = html! {
        h2 { "Config File Editor" }
        p { "File: " code { (config_path) } }
        @match notice {
            Some(Notice::Failed(msg)) => div.err { (msg) },
            Some(Notice::Saved(msg)) => div.msg { (msg) },
            None => {}
        }
        form method="post" action="/config/editor" {
            textarea name="content" rows=(rows) cols="100" { (content) }
            br;
            input type="submit" value="Save Configuration";
        }
    };

    layout::base_page("Config Editor", node_id, &editor_nav(node_id), EXTRA_CSS, &body)
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// GET /config/editor — show the config file in a textarea.
pub(crate) async fn handle_editor_get(
    auth: SysopAuth,
    State(state): State<HttpState>,
) -> Result<impl IntoResponse, StatusCode> {
    let node_id = auth.node_id;

    let Some(config_path) = state.station.config.storage.config_file_path.clone() else {
        return Ok(page_editor(
            &node_id,
            "(not set)",
            "",
            Some(Notice::Failed("Config file path is not configured.")),
        )
        .into_response());
    };

    let content = match tokio::fs::read_to_string(&config_path).await {
        Ok(c) => c,
        Err(e) => {
            return Ok(page_editor(
                &node_id,
                &config_path.display().to_string(),
                "",
                Some(Notice::Failed(&format!("Error reading config: {e}"))),
            )
            .into_response());
        }
    };

    Ok(page_editor(&node_id, &config_path.display().to_string(), &content, None).into_response())
}

/// Form data for the config editor POST.
#[derive(serde::Deserialize)]
pub(crate) struct EditorForm {
    pub content: String,
}

/// POST /config/editor — save the edited config file.
pub(crate) async fn handle_editor_post(
    auth: SysopAuth,
    State(state): State<HttpState>,
    axum::Form(form): axum::Form<EditorForm>,
) -> Result<impl IntoResponse, StatusCode> {
    let node_id = auth.node_id;

    let Some(config_path) = state.station.config.storage.config_file_path.clone() else {
        return Ok(page_editor(
            &node_id,
            "(not set)",
            &form.content,
            Some(Notice::Failed("Config file path is not configured -- cannot save.")),
        )
        .into_response());
    };

    let saved = save(&config_path, &form.content).await.map_err(|e| e.to_string());
    let notice = match &saved {
        Ok(()) => Notice::Saved(
            "Configuration saved successfully. Restart the node for changes to take effect.",
        ),
        Err(why) => Notice::Failed(why),
    };
    let path = config_path.display().to_string();
    Ok(page_editor(&node_id, &path, &form.content, Some(notice)).into_response())
}

#[derive(Debug, thiserror::Error)]
enum SaveError {
    #[error("Not saved: {0}")]
    Refused(#[from] ConfigError),
    #[error("Error writing config: {0}")]
    Write(#[from] std::io::Error),
}

async fn save(path: &Path, text: &str) -> Result<(), SaveError> {
    parse_kdl_station_config(text)?;
    file::replace(path, text).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf::station::testing::id;

    #[test]
    fn editor_page_contains_textarea() {
        let html =
            page_editor(&id("N7LEM"), "/etc/ubbnode.kdl", "NODECALL=N7LEM", None).into_string();
        assert!(html.contains("<textarea"));
        assert!(html.contains("NODECALL=N7LEM"));
        assert!(html.contains("/etc/ubbnode.kdl"));
        assert!(html.contains("Save Configuration"));
    }

    #[test]
    fn editor_page_with_success_message() {
        let html = page_editor(
            &id("N7LEM"),
            "/etc/ubbnode.kdl",
            "content",
            Some(Notice::Saved("Saved OK")),
        )
        .into_string();
        assert!(html.contains("Saved OK"));
        assert!(html.contains("class=\"msg\""));
    }

    #[test]
    fn editor_page_with_error_message() {
        let html = page_editor(
            &id("N7LEM"),
            "/etc/ubbnode.kdl",
            "content",
            Some(Notice::Failed("File not found")),
        )
        .into_string();
        assert!(html.contains("File not found"));
        assert!(html.contains("class=\"err\""));
    }

    #[test]
    fn editor_page_escapes_html() {
        let html =
            page_editor(&id("N7LEM"), "/path", "<script>alert(1)</script>", None).into_string();
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(html.contains("&lt;script&gt;"));
    }

    #[test]
    fn editor_page_empty_content() {
        let html = page_editor(&id("N7LEM"), "/path", "", None).into_string();
        assert!(html.contains("<textarea"));
        assert!(html.contains("rows=\"20\""));
    }
}
