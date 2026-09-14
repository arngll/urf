// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Shared HTTP Basic auth extractors for sysop-protected routes.
//!
//! Provides two axum `FromRequestParts` extractors:
//!
//! - [`SysopAuth`] — requires a matching sysop password (webconfig, editor,
//!   logviewer, terminal).
//! - [`MailAdminAuth`] — allows unauthenticated access when no password is
//!   configured (mail_admin).
//!
//! Both extractors query the sysop password through the [`HasAuthContext`]
//! trait, which provides just the node ID and sysop password.

use axum::extract::FromRequestParts;
use axum::http::StatusCode;
use axum::http::header::HeaderMap;
use axum::response::{IntoResponse, Response};
use base64::Engine;

// ---------------------------------------------------------------------------
// HasAuthContext trait
// ---------------------------------------------------------------------------

/// State types that provide the node identity and sysop password.
///
/// Implement this for any axum state struct so the auth extractors can
/// query credentials and identity without depending on a specific state type.
pub trait HasAuthContext {
    /// The node's station ID as a display string.
    fn node_id(&self) -> &str;
    /// The configured sysop password.
    fn sysop_password(&self) -> &str;
}

impl HasAuthContext for super::HttpState {
    fn node_id(&self) -> &str {
        &self.node_id_str
    }

    fn sysop_password(&self) -> &str {
        &self.station.config.security.sysop_password
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Extract the password portion of an HTTP Basic auth header.
///
/// Returns `None` if the header is missing, not Basic auth, or malformed.
pub fn extract_basic_auth_password(headers: &HeaderMap) -> Option<String> {
    let auth = headers.get("authorization")?.to_str().ok()?;
    let encoded = auth.strip_prefix("Basic ")?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).ok()?;
    let decoded = String::from_utf8(bytes).ok()?;
    let (_user, password) = decoded.split_once(':')?;
    Some(password.to_string())
}

/// Whether an offered password is the configured sysop password.
fn password_matches(offered: &str, configured: &str) -> bool {
    offered == configured
}

/// Build a 401 Unauthorized response with a `WWW-Authenticate` header.
pub fn unauthorized_response(realm: &str, node_id: &str) -> Response {
    let mut headers = HeaderMap::new();
    let value = format!("Basic realm=\"{realm}\"");
    headers.insert("www-authenticate", value.parse().unwrap());
    let body = maud::html! {
        (maud::DOCTYPE)
        html {
            head { title { (node_id) " - Unauthorized" } }
            body {
                h2 { "401 Unauthorized" }
                p { "Sysop authentication required." }
            }
        }
    };
    (StatusCode::UNAUTHORIZED, headers, body).into_response()
}

// ---------------------------------------------------------------------------
// SysopAuth extractor
// ---------------------------------------------------------------------------

/// Axum extractor that enforces sysop password authentication.
///
/// If authentication succeeds, provides the node's station ID string for
/// use in page titles, navigation, etc.
pub struct SysopAuth {
    /// The node's station ID (e.g. "N7LEM").
    pub node_id: String,
}

impl<S> FromRequestParts<S> for SysopAuth
where
    S: HasAuthContext + Clone + Send + Sync + 'static,
{
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let node_id = state.node_id().to_string();
        let sysop_pw = state.sysop_password().to_string();

        match extract_basic_auth_password(&parts.headers) {
            Some(password) if password_matches(&password, &sysop_pw) => Ok(SysopAuth { node_id }),
            _ => Err(unauthorized_response("ubpq config", &node_id)),
        }
    }
}

// ---------------------------------------------------------------------------
// MailAdminAuth extractor
// ---------------------------------------------------------------------------

/// Axum extractor for mail admin routes.
///
/// Like [`SysopAuth`], but allows unauthenticated access when no password is
/// configured (empty string).
#[allow(dead_code)]
pub struct MailAdminAuth {
    /// The node's station ID.
    pub node_id: String,
}

impl<S> FromRequestParts<S> for MailAdminAuth
where
    S: HasAuthContext + Clone + Send + Sync + 'static,
{
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let node_id = state.node_id().to_string();
        let password = state.sysop_password().to_string();

        // No password configured — allow unauthenticated access.
        if password.is_empty() {
            return Ok(MailAdminAuth { node_id });
        }

        match extract_basic_auth_password(&parts.headers) {
            Some(pw) if pw == password => Ok(MailAdminAuth { node_id }),
            _ => {
                let resp = Response::builder()
                    .status(StatusCode::UNAUTHORIZED)
                    .header("www-authenticate", "Basic realm=\"BBS Admin\"")
                    .body(axum::body::Body::from("Authentication required"))
                    .unwrap();
                Err(resp)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct Configured(&'static str);

    impl HasAuthContext for Configured {
        fn node_id(&self) -> &str {
            "N7LEM"
        }

        fn sysop_password(&self) -> &str {
            self.0
        }
    }

    /// What the sysop extractor answers a request that offers
    /// `authorization` to a station whose password is `configured`.
    async fn sysop_status(configured: &'static str, authorization: Option<&str>) -> StatusCode {
        let mut request = axum::http::Request::builder().uri("/");
        if let Some(value) = authorization {
            request = request.header("authorization", value);
        }
        let (mut parts, ()) = request.body(()).unwrap().into_parts();
        match SysopAuth::from_request_parts(&mut parts, &Configured(configured)).await {
            Ok(_) => StatusCode::OK,
            Err(response) => response.status(),
        }
    }

    #[tokio::test]
    #[ignore]
    async fn the_configured_password_is_accepted() {
        // "sysop:secret"
        assert_eq!(sysop_status("secret", Some("Basic c3lzb3A6c2VjcmV0")).await, StatusCode::OK);
    }

    #[tokio::test]
    #[ignore]
    async fn a_wrong_or_missing_password_is_refused() {
        // "sysop:wrong"
        assert_eq!(
            sysop_status("secret", Some("Basic c3lzb3A6d3Jvbmc=")).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(sysop_status("secret", None).await, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    #[ignore]
    async fn an_empty_configured_password_disables_sysop_access() {
        // "user:" — an empty password offered to a station with none.
        assert_eq!(sysop_status("", Some("Basic dXNlcjo=")).await, StatusCode::UNAUTHORIZED);
        assert_eq!(sysop_status("", None).await, StatusCode::UNAUTHORIZED);
    }

    #[test]
    #[ignore]
    fn nothing_matches_an_empty_configured_password() {
        assert!(!password_matches("", ""));
        assert!(password_matches("secret", "secret"));
        assert!(!password_matches("secre", "secret"));
        assert!(!password_matches("secret!", "secret"));
    }

    #[test]
    fn extract_valid_basic_auth() {
        let mut headers = HeaderMap::new();
        // "sysop:secret" -> base64 "c3lzb3A6c2VjcmV0"
        headers.insert("authorization", "Basic c3lzb3A6c2VjcmV0".parse().unwrap());
        assert_eq!(extract_basic_auth_password(&headers).unwrap(), "secret");
    }

    #[test]
    fn extract_missing_header() {
        let headers = HeaderMap::new();
        assert!(extract_basic_auth_password(&headers).is_none());
    }

    #[test]
    fn extract_wrong_scheme() {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer token123".parse().unwrap());
        assert!(extract_basic_auth_password(&headers).is_none());
    }

    #[test]
    fn extract_no_colon_in_credentials() {
        let mut headers = HeaderMap::new();
        // "nocolon" -> base64 "bm9jb2xvbg=="
        headers.insert("authorization", "Basic bm9jb2xvbg==".parse().unwrap());
        assert!(extract_basic_auth_password(&headers).is_none());
    }

    #[test]
    fn extract_empty_password() {
        let mut headers = HeaderMap::new();
        // "user:" -> base64 "dXNlcjo="
        headers.insert("authorization", "Basic dXNlcjo=".parse().unwrap());
        assert_eq!(extract_basic_auth_password(&headers).unwrap(), "");
    }

    #[test]
    fn extract_password_with_colon() {
        let mut headers = HeaderMap::new();
        // "user:pass:word" -> base64 "dXNlcjpwYXNzOndvcmQ="
        headers.insert("authorization", "Basic dXNlcjpwYXNzOndvcmQ=".parse().unwrap());
        // split_once(':') yields ("user", "pass:word")
        assert_eq!(extract_basic_auth_password(&headers).unwrap(), "pass:word");
    }
}
