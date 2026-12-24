// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: (&str, &str) = ("host", "station.example:8080");

    fn admitted(method: Method, headers: &[(&'static str, &'static str)]) -> bool {
        let headers = headers
            .iter()
            .map(|(name, value)| (HeaderName::from_static(name), HeaderValue::from_static(value)))
            .collect();
        admits(&method, &headers)
    }

    #[test]
    fn a_request_that_only_reads_is_admitted_from_any_site() {
        let from_elsewhere =
            [HOST, ("sec-fetch-site", "cross-site"), ("origin", "http://elsewhere.example")];
        for method in [Method::GET, Method::HEAD, Method::OPTIONS] {
            assert!(admitted(method.clone(), &from_elsewhere), "{method}");
        }
    }

    #[test]
    fn a_change_from_another_site_is_refused_whatever_its_method() {
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            let refused = !admitted(method.clone(), &[HOST, ("sec-fetch-site", "cross-site")]);
            assert!(refused, "{method}");
        }
    }

    #[test]
    fn a_change_from_another_host_of_the_same_site_is_refused() {
        assert!(!admitted(Method::POST, &[HOST, ("sec-fetch-site", "same-site")]));
    }

    #[test]
    fn a_change_from_the_stations_own_page_or_from_the_user_is_admitted() {
        assert!(admitted(Method::POST, &[HOST, ("sec-fetch-site", "same-origin")]));
        assert!(admitted(Method::POST, &[HOST, ("sec-fetch-site", "none")]));
    }

    #[test]
    fn the_origin_does_not_count_when_the_browser_says_what_the_site_is() {
        let own = ("origin", "http://station.example:8080");
        let other = ("origin", "http://elsewhere.example");
        assert!(!admitted(Method::POST, &[HOST, ("sec-fetch-site", "cross-site"), own]));
        assert!(admitted(Method::POST, &[HOST, ("sec-fetch-site", "same-origin"), other]));
    }

    #[test]
    fn an_origin_with_the_host_and_port_of_the_request_is_admitted() {
        assert!(admitted(Method::POST, &[HOST, ("origin", "http://station.example:8080")]));
        assert!(admitted(Method::POST, &[HOST, ("origin", "http://Station.Example:8080")]));
        let ipv6 = [("host", "[2001:db8::1]:8080"), ("origin", "http://[2001:db8::1]:8080")];
        assert!(admitted(Method::POST, &ipv6));
    }

    #[test]
    fn a_port_that_is_not_written_is_the_one_of_the_origins_scheme() {
        let host = ("host", "station.example");
        assert!(admitted(Method::POST, &[host, ("origin", "https://station.example")]));
        assert!(admitted(Method::POST, &[host, ("origin", "https://station.example:443")]));
        assert!(!admitted(Method::POST, &[host, ("origin", "https://station.example:80")]));
        let written = ("host", "station.example:80");
        assert!(admitted(Method::POST, &[written, ("origin", "http://station.example")]));
    }

    #[test]
    fn an_origin_with_another_host_or_port_is_refused() {
        assert!(!admitted(Method::POST, &[HOST, ("origin", "http://elsewhere.example:8080")]));
        assert!(!admitted(Method::POST, &[HOST, ("origin", "http://station.example:9090")]));
        assert!(!admitted(Method::POST, &[HOST, ("origin", "http://station.example")]));
    }

    #[test]
    fn an_origin_that_names_no_host_or_has_none_to_be_compared_with_is_refused() {
        assert!(!admitted(Method::POST, &[HOST, ("origin", "null")]));
        assert!(!admitted(Method::POST, &[HOST, ("origin", "")]));
        assert!(!admitted(Method::POST, &[("origin", "http://station.example:8080")]));
    }

    #[test]
    fn a_client_that_is_no_browser_sends_neither_header_and_is_admitted() {
        assert!(admitted(Method::POST, &[HOST]));
    }
}
