// SPDX-License-Identifier: ISC

//! Design: [users](/docs/userd/design/users.md)

use axum::RequestPartsExt;
use axum::extract::FromRequestParts;
use axum::http::StatusCode;
use axum::http::header::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum_extra::TypedHeader;
use axum_extra::headers::Authorization;
use axum_extra::headers::authorization::Basic;

use urf::station;
use userd_client::auth::{AuthService, Login, Refused};

pub(crate) trait HasAuthContext {
    fn node_id(&self) -> &station::Id;
    fn auth(&self) -> &AuthService;
}

impl HasAuthContext for super::HttpState {
    fn node_id(&self) -> &station::Id {
        &self.station.my_id
    }

    fn auth(&self) -> &AuthService {
        &self.users.auth
    }
}

async fn basic(parts: &mut axum::http::request::Parts) -> Option<Basic> {
    let TypedHeader(Authorization(basic)) = parts.extract().await.ok()?;
    Some(basic)
}

pub(crate) fn unauthorized_response(realm: &str, node_id: &station::Id) -> Response {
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

pub(crate) struct SysopAuth {
    pub node_id: station::Id,
    /// The sysop who authenticated.
    pub operator: urf::station::Callsign,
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
        let node_id = *state.node_id();
        let Some(basic) = basic(parts).await else {
            return Err(unauthorized_response("stationd config", &node_id));
        };
        let named = match basic.username() {
            "" => node_id.to_string(),
            user => user.to_owned(),
        };
        let Ok(operator) = urf::station::Callsign::new(&named) else {
            return Err(unauthorized_response("stationd config", &node_id));
        };
        match state.auth().log_in("HTTP", &operator, basic.password()).await {
            Ok(Ok(Login { sysop: true })) => Ok(Self { node_id, operator }),
            Ok(Ok(Login { sysop: false }) | Err(Refused::WrongPassword | Refused::Disabled)) => {
                Err(unauthorized_response("stationd config", &node_id))
            }
            Err(e) => {
                log::warn!("HTTP: verifying {operator}: {e}");
                Err(StatusCode::SERVICE_UNAVAILABLE.into_response())
            }
        }
    }
}

pub(crate) struct UserAuth {
    pub operator: urf::station::Callsign,
}

impl<S> FromRequestParts<S> for UserAuth
where
    S: HasAuthContext + Clone + Send + Sync + 'static,
{
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let node_id = *state.node_id();
        let refused = || unauthorized_response("stationd", &node_id);
        let basic = basic(parts).await.ok_or_else(refused)?;
        let operator = urf::station::Callsign::new(basic.username()).map_err(|_| refused())?;
        match state.auth().log_in("HTTP", &operator, basic.password()).await {
            Ok(Ok(_)) => Ok(Self { operator }),
            Ok(Err(Refused::WrongPassword | Refused::Disabled)) => Err(refused()),
            Err(e) => {
                log::warn!("HTTP: verifying {operator}: {e}");
                Err(StatusCode::SERVICE_UNAVAILABLE.into_response())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf::station::testing::who;

    #[derive(Clone)]
    struct Configured {
        auth: AuthService,
        id: station::Id,
    }

    impl HasAuthContext for Configured {
        fn node_id(&self) -> &station::Id {
            &self.id
        }

        fn auth(&self) -> &AuthService {
            &self.auth
        }
    }

    async fn configured(password: &str) -> Configured {
        let auth = userd::test_util::served().client.auth;
        if !password.is_empty() {
            auth.set_password(&who("N7LEM"), password).await.unwrap();
            auth.grant(&who("N7LEM"), userd_client::auth::Role::Sysop).await.unwrap();
        }
        Configured { auth, id: urf::station::testing::id("N7LEM") }
    }

    async fn sysop_status(configured: &Configured, authorization: Option<&str>) -> StatusCode {
        let mut request = axum::http::Request::builder().uri("/");
        if let Some(value) = authorization {
            request = request.header("authorization", value);
        }
        let (mut parts, ()) = request.body(()).unwrap().into_parts();
        match SysopAuth::from_request_parts(&mut parts, configured).await {
            Ok(_) => StatusCode::OK,
            Err(response) => response.status(),
        }
    }

    #[tokio::test]
    async fn the_sysop_password_is_accepted_for_the_station_callsign_or_no_user_name() {
        let state = configured("secret").await;
        assert_eq!(sysop_status(&state, Some("Basic TjdMRU06c2VjcmV0")).await, StatusCode::OK);
        assert_eq!(sysop_status(&state, Some("Basic bjdsZW06c2VjcmV0")).await, StatusCode::OK);
        assert_eq!(sysop_status(&state, Some("Basic OnNlY3JldA==")).await, StatusCode::OK);
        assert_eq!(
            sysop_status(&state, Some("Basic c3lzb3A6c2VjcmV0")).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn a_wrong_or_missing_password_is_refused() {
        let state = configured("secret").await;
        assert_eq!(
            sysop_status(&state, Some("Basic c3lzb3A6d3Jvbmc=")).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(sysop_status(&state, None).await, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn a_login_is_unavailable_and_not_refused_while_userd_does_not_answer() {
        let nowhere = urf::dial::Address::Unix("/nonexistent/userd.sock".into());
        let auth = userd_client::Client::at(&nowhere).unwrap().auth;
        let state = Configured { auth, id: urf::station::testing::id("N7LEM") };
        let credentials = "Basic TjdMRU06c2VjcmV0";
        let status = sysop_status(&state, Some(credentials)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

        let request = axum::http::Request::builder().header("authorization", credentials);
        let (mut parts, ()) = request.body(()).unwrap().into_parts();
        let refused = UserAuth::from_request_parts(&mut parts, &state).await.err().unwrap();
        assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test(start_paused = true)]
    async fn a_login_that_userd_does_not_answer_within_five_seconds_is_unavailable() {
        use urf::telemetry::testing::{keep_warnings, warnings_about};
        const CREDENTIALS: &str = "Basic RzRLTFg6c2VjcmV0";
        const UNCHECKED: &str = "G4KLX cannot be checked: userd did not answer within 5s";
        keep_warnings();
        let (users, _asked) = userd::test_util::client_withholding(&["LogIn"]);
        let state = Configured { auth: users.auth, id: urf::station::testing::id("N7LEM") };
        let asked = tokio::time::Instant::now();
        let status = sysop_status(&state, Some(CREDENTIALS)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(asked.elapsed(), std::time::Duration::from_secs(5));
        assert_eq!(warnings_about("G4KLX"), [UNCHECKED]);

        let request = axum::http::Request::builder().header("authorization", CREDENTIALS);
        let (mut parts, ()) = request.body(()).unwrap().into_parts();
        let asked = tokio::time::Instant::now();
        let refused = UserAuth::from_request_parts(&mut parts, &state).await.err().unwrap();
        assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(asked.elapsed(), std::time::Duration::from_secs(5));
        assert_eq!(warnings_about("G4KLX"), [UNCHECKED, UNCHECKED]);
    }

    #[tokio::test]
    async fn a_user_who_is_not_sysop_is_refused_even_with_the_right_password() {
        let state = configured("secret").await;
        state.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        assert_eq!(
            sysop_status(&state, Some("Basic SzFBQkM6aHVudGVyMg==")).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn an_empty_configured_password_disables_sysop_access() {
        let state = configured("").await;
        assert_eq!(sysop_status(&state, Some("Basic dXNlcjo=")).await, StatusCode::UNAUTHORIZED);
        assert_eq!(sysop_status(&state, None).await, StatusCode::UNAUTHORIZED);
    }
}
