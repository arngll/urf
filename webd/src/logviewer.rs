// SPDX-License-Identifier: ISC

//! Log viewer — web-based log file browser.
//!
//! Lists available log files from the node's storage directory and allows
//! viewing them as pre-formatted HTML.  Uses maud compile-time templates
//! with automatic escaping.

use std::path::Path;
use urf::station;

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use maud::{Html, html};

use super::HttpState;

use super::auth::SysopAuth;
use super::layout;

/// Extra CSS for the log viewer (beyond shared base).
const EXTRA_CSS: &str = r"
pre { background: #fff; border: 1px solid #ccc; padding: 10px; overflow-x: auto; font-size: 13px; max-height: 80vh; overflow-y: auto; }
";

// ---------------------------------------------------------------------------
// Log file discovery
// ---------------------------------------------------------------------------

/// Known log file extensions to look for.
const LOG_EXTENSIONS: &[&str] = &["log", "txt", "adif", "adi"];

/// Discover log files in the given directory.
pub(crate) async fn discover_log_files(storage: &Path) -> Vec<LogFileInfo> {
    let mut files = Vec::new();

    scan_dir_for_logs(storage, storage, &mut files).await;

    // Also look in the common subdirectories.
    for subdir in &["logs", "Logs", "log", "Log"] {
        let sub_path = storage.join(subdir);
        if tokio::fs::metadata(&sub_path).await.is_ok_and(|m| m.is_dir()) {
            scan_dir_for_logs(&sub_path, storage, &mut files).await;
        }
    }

    files.sort_by(|a, b| a.name.cmp(&b.name));
    files
}

async fn scan_dir_for_logs(dir: &Path, base: &Path, files: &mut Vec<LogFileInfo>) {
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return;
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        let Ok(metadata) = entry.metadata().await else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }

        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();

        if LOG_EXTENSIONS.contains(&ext.as_str()) {
            let name = path.strip_prefix(base).unwrap_or(&path).to_string_lossy().to_string();
            files.push(LogFileInfo { name, size: metadata.len() });
        }
    }
}

/// Information about a discovered log file.
#[derive(Debug, Clone)]
pub(crate) struct LogFileInfo {
    /// Relative name (for display and URL).
    pub name: String,
    /// File size in bytes.
    pub size: u64,
}

fn href(name: &str) -> String {
    const KEPT: &percent_encoding::AsciiSet =
        &percent_encoding::NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'/');
    format!("/logs/{}", percent_encoding::utf8_percent_encode(name, KEPT))
}

/// Format a file size for display.
pub(crate) fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

// ---------------------------------------------------------------------------
// Navigation
// ---------------------------------------------------------------------------

/// Navigation bar for the log viewer pages.
fn log_nav(node_id: &station::Id) -> Html {
    html! {
        div.nav {
            strong { (node_id) }
            " | "
            a href="/" { "Home" }
            a href="/logs" { "Logs" }
            a href="/config/" { "Config" }
        }
    }
}

// ---------------------------------------------------------------------------
// Page generators
// ---------------------------------------------------------------------------

/// Generate the log index page markup.
pub(crate) fn page_log_index(node_id: &station::Id, storage: &str, files: &[LogFileInfo]) -> Html {
    let body = html! {
        h2 { "Log Files" }
        p { "Storage directory: " code { (storage) } }
        table {
            tr { th { "File" } th { "Size" } }
            @if files.is_empty() {
                tr { td colspan="2" { "(no log files found)" } }
            } @else {
                @for f in files {
                    tr {
                        td { a href=(href(&f.name)) { (f.name) } }
                        td { (format_size(f.size)) }
                    }
                }
            }
        }
    };

    layout::base_page("Logs", node_id, &log_nav(node_id), EXTRA_CSS, &body)
}

/// Generate a page showing log file contents.
pub(crate) fn page_log_view(node_id: &station::Id, log_name: &str, content: &str) -> Html {
    let body = html! {
        h2 { "Log: " (log_name) }
        p { a href="/logs" { (Html::from_already_escaped_const("&laquo;")) " Back to log list" } }
        pre { (content) }
    };

    layout::base_page(&format!("Log: {log_name}"), node_id, &log_nav(node_id), EXTRA_CSS, &body)
}

/// Generate an error page for log viewing.
pub(crate) fn page_log_error(node_id: &station::Id, message: &str) -> Html {
    let body = html! {
        h2 { "Error" }
        p { (message) }
        p { a href="/logs" { (Html::from_already_escaped_const("&laquo;")) " Back to log list" } }
    };

    layout::base_page("Log Error", node_id, &log_nav(node_id), EXTRA_CSS, &body)
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// GET /logs — list available log files.
pub(crate) async fn handle_logs_index(
    auth: SysopAuth,
    State(state): State<HttpState>,
) -> Result<impl IntoResponse, StatusCode> {
    let node_id = auth.node_id;

    let storage = &state.station.config.storage.dir;
    let files = discover_log_files(storage).await;
    Ok(page_log_index(&node_id, &storage.display().to_string(), &files).into_response())
}

/// GET /logs/{name} — view a specific log file.
pub(crate) async fn handle_log_view(
    auth: SysopAuth,
    State(state): State<HttpState>,
    AxumPath(name): AxumPath<String>,
) -> Result<impl IntoResponse, StatusCode> {
    let node_id = auth.node_id;

    let storage = &state.station.config.storage.dir;
    let files = discover_log_files(storage).await;
    if !files.iter().any(|file| file.name == name) {
        return Ok(
            page_log_error(&node_id, &format!("Log file '{name}' not found.")).into_response()
        );
    }

    let content = match tokio::fs::read(storage.join(&name)).await {
        Ok(bytes) => {
            if bytes.len() > 1_048_576 {
                let start = bytes.len() - 1_048_576;
                format!(
                    "[... truncated, showing last 1MB of {} total ...]\n{}",
                    format_size(bytes.len() as u64),
                    String::from_utf8_lossy(&bytes[start..]),
                )
            } else {
                String::from_utf8_lossy(&bytes).to_string()
            }
        }
        Err(e) => {
            return Ok(
                page_log_error(&node_id, &format!("Error reading '{name}': {e}")).into_response()
            );
        }
    };

    Ok(page_log_view(&node_id, &name, &content).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use urf::station::testing::id;

    #[test]
    fn format_size_bytes() {
        assert_eq!(format_size(100), "100 B");
        assert_eq!(format_size(0), "0 B");
    }

    #[test]
    fn format_size_kilobytes() {
        assert_eq!(format_size(2048), "2.0 KB");
    }

    #[test]
    fn format_size_megabytes() {
        assert_eq!(format_size(5 * 1024 * 1024), "5.0 MB");
    }

    #[tokio::test]
    async fn discover_log_files_from_tmpdir() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("test.log"), "hello").unwrap();
        fs::write(dir.path().join("test.txt"), "world").unwrap();
        fs::write(dir.path().join("test.bin"), "binary").unwrap();

        let files = discover_log_files(dir.path()).await;
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["test.log", "test.txt"]);
    }

    #[tokio::test]
    async fn a_log_in_a_subdirectory_of_the_storage_is_not_listed() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("ubbnode.log"), "here").unwrap();
        fs::create_dir(dir.path().join("logs")).unwrap();
        fs::write(dir.path().join("logs").join("connect.log"), "below").unwrap();

        let files = discover_log_files(dir.path()).await;
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["ubbnode.log"]);
    }

    #[tokio::test]
    async fn discover_log_files_nonexistent_dir() {
        let files = discover_log_files(Path::new("/nonexistent/path/abc123")).await;
        assert!(files.is_empty());
    }

    #[test]
    fn page_log_index_contains_files() {
        let files = vec![LogFileInfo { name: "node.log".into(), size: 12345 }];
        let html = page_log_index(&id("N7LEM"), "/tmp", &files).into_string();
        assert!(html.contains("node.log"));
        assert!(html.contains("12.1 KB"));
        assert!(html.contains("/logs/node.log"));
    }

    #[test]
    fn page_log_index_empty() {
        let html = page_log_index(&id("N7LEM"), "/tmp", &[]).into_string();
        assert!(html.contains("no log files found"));
    }

    #[test]
    fn page_log_view_shows_content() {
        let html = page_log_view(&id("N7LEM"), "test.log", "line1\nline2\nline3").into_string();
        assert!(html.contains("test.log"));
        assert!(html.contains("line1"));
        assert!(html.contains("line3"));
        assert!(html.contains("<pre>"));
    }

    #[test]
    fn page_log_view_escapes_html() {
        let html = page_log_view(&id("N7LEM"), "test.log", "<script>bad</script>").into_string();
        assert!(!html.contains("<script>bad</script>"));
        assert!(html.contains("&lt;script&gt;"));
    }

    #[test]
    fn page_log_error_shows_message() {
        let html = page_log_error(&id("N7LEM"), "File not found").into_string();
        assert!(html.contains("File not found"));
        assert!(html.contains("Error"));
    }
    #[test]
    fn a_log_link_encodes_what_a_path_segment_cannot_hold() {
        assert_eq!(href("ubbnode.log"), "/logs/ubbnode.log");
        assert_eq!(href("logs/connect.log"), "/logs/logs%2Fconnect.log");
        assert_eq!(href("a b#c?d%e.log"), "/logs/a%20b%23c%3Fd%25e.log");
        assert_eq!(href("übung.log"), "/logs/%C3%BCbung.log");
    }
}
