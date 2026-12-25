// SPDX-License-Identifier: ISC

use axum::extract::Request;
use axum::http::uri::Authority;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

const FETCH_SITE: &str = "sec-fetch-site";

pub(crate) async fn refuse_other_sites(request: Request, next: Next) -> Response {
    if admits(request.method(), request.uri(), request.headers()) {
        return next.run(request).await;
    }
    log::warn!("HTTP: {} {} refused: another site sent it", request.method(), request.uri().path());
    (StatusCode::FORBIDDEN, "This request was sent by another site.").into_response()
}

fn admits(method: &Method, uri: &Uri, headers: &HeaderMap) -> bool {
    let reads = matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    if reads && !opens_websocket(headers) {
        return true;
    }
    if let Some(site) = headers.get(FETCH_SITE) {
        return site == "same-origin" || site == "none";
    }
    let Some(origin) = headers.get(header::ORIGIN) else { return true };
    host_asked(uri, headers).is_some_and(|host| is_origin_of(origin, &host))
}

fn host_asked(uri: &Uri, headers: &HeaderMap) -> Option<Authority> {
    if let Some(authority) = uri.authority() {
        return Some(authority.clone());
    }
    Authority::try_from(headers.get(header::HOST)?.as_bytes()).ok()
}

fn opens_websocket(headers: &HeaderMap) -> bool {
    headers
        .get(header::UPGRADE)
        .is_some_and(|upgrade| upgrade.as_bytes().eq_ignore_ascii_case(b"websocket"))
}

fn is_origin_of(origin: &HeaderValue, host: &Authority) -> bool {
    let Ok(origin) = Uri::try_from(origin.as_bytes()) else { return false };
    let default_port = match origin.scheme_str() {
        Some("http") => 80,
        Some("https") => 443,
        _ => return false,
    };
    let port = |authority: &Authority| authority.port_u16().unwrap_or(default_port);
    origin.authority().is_some_and(|origin| {
        origin.host().eq_ignore_ascii_case(host.host()) && port(origin) == port(host)
    })
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderName;

    use super::*;

    const HOST: (&str, &str) = ("host", "station.example:8080");

    fn admitted(method: &Method, headers: &[(&'static str, &'static str)]) -> bool {
        admitted_to("/chat/send", method, headers)
    }

    fn admitted_to(
        uri: &'static str,
        method: &Method,
        headers: &[(&'static str, &'static str)],
    ) -> bool {
        let headers = headers
            .iter()
            .map(|(name, value)| (HeaderName::from_static(name), HeaderValue::from_static(value)))
            .collect();
        admits(method, &Uri::from_static(uri), &headers)
    }

    #[test]
    fn a_request_that_only_reads_is_admitted_from_any_site() {
        let from_elsewhere =
            [HOST, ("sec-fetch-site", "cross-site"), ("origin", "http://elsewhere.example")];
        for method in [Method::GET, Method::HEAD, Method::OPTIONS] {
            assert!(admitted(&method, &from_elsewhere), "{method}");
        }
    }

    #[test]
    fn a_change_from_another_site_is_refused_whatever_its_method() {
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            let refused = !admitted(&method, &[HOST, ("sec-fetch-site", "cross-site")]);
            assert!(refused, "{method}");
        }
    }

    #[test]
    fn a_change_from_another_host_of_the_same_site_is_refused() {
        assert!(!admitted(&Method::POST, &[HOST, ("sec-fetch-site", "same-site")]));
    }

    #[test]
    fn a_change_from_the_stations_own_page_or_from_the_user_is_admitted() {
        assert!(admitted(&Method::POST, &[HOST, ("sec-fetch-site", "same-origin")]));
        assert!(admitted(&Method::POST, &[HOST, ("sec-fetch-site", "none")]));
    }

    #[test]
    fn the_origin_does_not_count_when_the_browser_says_what_the_site_is() {
        let own = ("origin", "http://station.example:8080");
        let other = ("origin", "http://elsewhere.example");
        assert!(!admitted(&Method::POST, &[HOST, ("sec-fetch-site", "cross-site"), own]));
        assert!(admitted(&Method::POST, &[HOST, ("sec-fetch-site", "same-origin"), other]));
    }

    #[test]
    fn an_origin_with_the_host_and_port_of_the_request_is_admitted() {
        assert!(admitted(&Method::POST, &[HOST, ("origin", "http://station.example:8080")]));
        assert!(admitted(&Method::POST, &[HOST, ("origin", "http://Station.Example:8080")]));
        let ipv6 = [("host", "[2001:db8::1]:8080"), ("origin", "http://[2001:db8::1]:8080")];
        assert!(admitted(&Method::POST, &ipv6));
    }

    #[test]
    fn a_port_that_is_not_written_is_the_one_of_the_origins_scheme() {
        let host = ("host", "station.example");
        assert!(admitted(&Method::POST, &[host, ("origin", "https://station.example")]));
        assert!(admitted(&Method::POST, &[host, ("origin", "https://station.example:443")]));
        assert!(!admitted(&Method::POST, &[host, ("origin", "https://station.example:80")]));
        let written = ("host", "station.example:80");
        assert!(admitted(&Method::POST, &[written, ("origin", "http://station.example")]));
    }

    #[test]
    fn an_origin_with_another_host_or_port_is_refused() {
        assert!(!admitted(&Method::POST, &[HOST, ("origin", "http://elsewhere.example:8080")]));
        assert!(!admitted(&Method::POST, &[HOST, ("origin", "http://station.example:9090")]));
        assert!(!admitted(&Method::POST, &[HOST, ("origin", "http://station.example")]));
    }

    #[test]
    fn an_origin_that_names_no_host_or_has_none_to_be_compared_with_is_refused() {
        assert!(!admitted(&Method::POST, &[HOST, ("origin", "null")]));
        assert!(!admitted(&Method::POST, &[HOST, ("origin", "")]));
        assert!(!admitted(&Method::POST, &[("origin", "http://station.example:8080")]));
    }

    #[test]
    fn over_http2_the_origin_is_compared_with_the_authority_that_the_request_names() {
        let uri = "https://station.example:8443/chat/send";
        let own = ("origin", "https://station.example:8443");
        let other = ("origin", "https://elsewhere.example:8443");
        for method in [Method::POST, Method::CONNECT] {
            assert!(admitted_to(uri, &method, &[own]), "{method}");
            assert!(!admitted_to(uri, &method, &[other]), "{method}");
        }
    }

    #[test]
    fn the_authority_that_the_request_names_counts_and_not_a_host_header_beside_it() {
        let uri = "https://station.example:8443/chat/send";
        let host = ("host", "elsewhere.example:8443");
        let own = ("origin", "https://station.example:8443");
        assert!(admitted_to(uri, &Method::POST, &[host, own]));
        let other = ("origin", "https://elsewhere.example:8443");
        assert!(!admitted_to(uri, &Method::POST, &[host, other]));
    }

    const WEBSOCKET: (&str, &str) = ("upgrade", "websocket");

    #[test]
    fn a_websocket_that_another_sites_page_opens_is_refused() {
        let elsewhere = ("origin", "http://elsewhere.example");
        assert!(!admitted(&Method::GET, &[HOST, WEBSOCKET, elsewhere]));
        assert!(!admitted(&Method::GET, &[HOST, ("upgrade", "WebSocket"), elsewhere]));
        assert!(!admitted(&Method::GET, &[HOST, WEBSOCKET, ("sec-fetch-site", "cross-site")]));
    }

    #[test]
    fn a_websocket_that_the_stations_own_page_or_a_program_opens_is_admitted() {
        let own = ("origin", "http://station.example:8080");
        assert!(admitted(&Method::GET, &[HOST, WEBSOCKET, own]));
        assert!(admitted(&Method::GET, &[HOST, WEBSOCKET, ("sec-fetch-site", "same-origin")]));
        assert!(admitted(&Method::GET, &[HOST, WEBSOCKET]));
    }

    #[test]
    fn a_client_that_is_no_browser_sends_neither_header_and_is_admitted() {
        assert!(admitted(&Method::POST, &[HOST]));
    }
}
