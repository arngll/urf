// SPDX-License-Identifier: ISC

use super::*;
use axum::extract::FromRequest as _;
use messagesd_client::message::{Requester, Scope};
use tower::ServiceExt;
use urf::station::testing::who;
use userd_client::auth::{Flags, Role, Roles};

mod traffic;

async fn webmail_as(caller: &str, roles: Roles) -> (Router, String) {
    let (_ts, router, cookie) = webmail_station(caller, roles).await;
    (router, cookie)
}

async fn webmail_station(
    caller: &str,
    roles: Roles,
) -> (testkit::messagesd::TestStation, Router, String) {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    let header = |msg_type, to: &str, subject: &str| {
        let mut header = urf_mail::message::testing::new_message(
            msg_type,
            "N7LEM",
            to,
            subject,
            jiff::Timestamp::UNIX_EPOCH,
        );
        header.attachments =
            vec![urf_mail::Attachment::new("note.txt".into(), "text/plain".into(), &b"note"[..])];
        header
    };
    let personal = ts
        .store
        .messages
        .create_message(
            header(message::Type::Personal, "W1AW", "For W1AW only"),
            "the private body",
        )
        .unwrap();
    assert_eq!(personal, message::Id(1));
    let bulletin = ts
        .store
        .messages
        .create_message(header(message::Type::Bulletin, "ALL", "For everyone"), "the public body")
        .unwrap();
    assert_eq!(bulletin, message::Id(2));

    for role in roles.iter() {
        ts.users.auth.grant(&who(caller), role).await.unwrap();
    }
    let state = WebMailState {
        messages: Some(ts.messagesd.messages.clone()),
        ..webmail_state(&ts, ts.users.auth.clone())
    };
    let key = state.sessions.lock().unwrap().create(&who(caller));
    (ts, routes(state), format!("webmail_session={key}"))
}

fn webmail_state(
    ts: &testkit::messagesd::TestStation,
    auth: userd_client::auth::AuthService,
) -> WebMailState {
    WebMailState {
        clock: urf::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
        node_id: urf::station::testing::id("N7LEM"),
        charset: Charset::default(),
        data_dir: std::path::PathBuf::new(),
        messages: None,
        traffic: ts.messagesd.traffic.clone(),
        profiles: ts.users.profiles.clone(),
        auth,
        sessions: Arc::new(Mutex::new(SessionStore::new(rand::make_rng::<StdRng>()))),
    }
}

async fn request(router: &Router, method: &str, uri: &str, cookie: &str) -> (StatusCode, String) {
    let request = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", cookie)
        .body(Body::empty())
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

async fn login(
    ts: &testkit::messagesd::TestStation,
    auth: userd_client::auth::AuthService,
    secure: bool,
) -> axum::response::Response {
    routes(webmail_state(ts, auth)).oneshot(login_request(secure)).await.unwrap()
}

fn login_request(secure: bool) -> axum::http::Request<Body> {
    axum::http::Request::builder()
        .method("POST")
        .uri("/login")
        .extension(ConnectInfo(Arrived {
            local: "127.0.0.1:8080".parse().unwrap(),
            remote: "127.0.0.1:50000".parse().unwrap(),
            secure,
        }))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("call=k1abc&password=hunter2"))
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn the_login_page_says_that_nobody_can_log_in_when_userd_is_silent_for_five_seconds() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    let (users, _asked) = userd::test_util::client_withholding(&["LogIn"]);
    let asked = tokio::time::Instant::now();
    let response = login(&ts, users.auth, false).await;
    assert_eq!(asked.elapsed(), std::time::Duration::from_secs(5));
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let page = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let page = String::from_utf8_lossy(&page);
    assert!(
        page.contains("<p class=\"error\">Nobody can log in now; try again later</p>"),
        "{page}"
    );
}

#[tokio::test]
async fn the_login_page_says_that_nobody_can_log_in_while_userd_does_not_answer() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    let nowhere = urf::dial::Address::Unix("/nonexistent/userd.sock".into());
    let away = userd_client::Client::at(&nowhere).auth;
    let response = login(&ts, away, false).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers().get("set-cookie"), None);
    let page = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let page = String::from_utf8_lossy(&page);
    assert!(
        page.contains("<p class=\"error\">Nobody can log in now; try again later</p>"),
        "{page}"
    );
}

#[tokio::test]
async fn a_login_sets_a_session_cookie_that_is_secure_only_over_tls() {
    for (secure, expected) in [
        (false, "; HttpOnly; SameSite=Strict; Path=/webmail"),
        (true, "; HttpOnly; SameSite=Strict; Secure; Path=/webmail"),
    ] {
        let (ts, _cancel) = testkit::messagesd::spawn_station();
        ts.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        let response = login(&ts, ts.users.auth.clone(), secure).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let profile = ts.users.profiles.get(&who("K1ABC")).await.unwrap().unwrap();
        assert_eq!(profile.last_connected, Some(jiff::Timestamp::constant(1_700_000_000, 0)));
        let cookie = response.headers().get("set-cookie").unwrap().to_str().unwrap();
        let (key, attributes) = cookie.split_once(';').unwrap();
        assert_eq!(key.len(), "webmail_session=".len() + 32, "{cookie}");
        assert_eq!(format!(";{attributes}"), expected, "secure={secure}");
    }
}

#[tokio::test]
async fn template_files_are_for_a_session_only() {
    let (webmail, cookie) = webmail_as("VK2DOT", Roles::default()).await;
    assert_eq!(
        request(&webmail, "GET", "/WMFile/Std/style.css", "").await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(&webmail, "GET", "/WMFile/Std/style.css", &cookie).await.0,
        StatusCode::NOT_FOUND,
        "a session is let in, and nothing is there to find"
    );
}

#[tokio::test]
async fn a_stranger_cannot_read_anothers_personal_message() {
    let (webmail, cookie) = webmail_as("VK2DOT", Roles::default()).await;
    for uri in ["/read/W1AW/1", "/reply/W1AW/1", "/forward/W1AW/1"] {
        let (status, body) = request(&webmail, "GET", uri, &cookie).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(body.contains("Not authorized to read this message"), "{uri}: {body}");
        assert!(!body.contains("the private body"), "{uri}: {body}");
    }
    for uri in ["/display-text/W1AW/1", "/attachment/0/W1AW/1"] {
        let (status, body) = request(&webmail, "GET", uri, &cookie).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {body}");
    }
    let (_, body) = request(&webmail, "GET", "/list", &cookie).await;
    assert!(!body.contains("For W1AW only"), "{body}");
    assert!(body.contains("For everyone"), "{body}");
}

#[tokio::test]
async fn the_recipient_and_the_sysop_read_a_personal_message() {
    for (caller, roles) in
        [("W1AW", Roles::default()), ("N7LEM", Roles::default()), ("VK2DOT", Role::Sysop.into())]
    {
        let (webmail, cookie) = webmail_as(caller, roles).await;
        let (status, body) = request(&webmail, "GET", "/read/W1AW/1", &cookie).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("the private body"), "{caller}: {body}");
        let (status, body) = request(&webmail, "GET", "/display-text/W1AW/1", &cookie).await;
        assert_eq!(status, StatusCode::OK, "{caller}: {body}");
        let (status, _) = request(&webmail, "GET", "/attachment/0/W1AW/1", &cookie).await;
        assert_eq!(status, StatusCode::OK, "{caller}");
        let (_, body) = request(&webmail, "GET", "/list", &cookie).await;
        assert!(body.contains("For W1AW only"), "{caller}: {body}");
    }
}

#[tokio::test]
async fn anyone_reads_a_bulletin() {
    let (webmail, cookie) = webmail_as("VK2DOT", Roles::default()).await;
    let (status, body) = request(&webmail, "GET", "/read/ALL/1", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("the public body"), "{body}");
    let (status, _) = request(&webmail, "GET", "/attachment/0/ALL/1", &cookie).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_number_that_the_area_does_not_have_is_not_found() {
    let (webmail, cookie) = webmail_as("VK2DOT", Roles::default()).await;
    for uri in ["/read/ALL/2", "/read/WX/1", "/reply/ALL/2", "/forward/WX/1"] {
        let (status, body) = request(&webmail, "GET", uri, &cookie).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(body.contains("Message not found"), "{uri}: {body}");
    }
    for uri in ["/display-text/ALL/2", "/attachment/0/WX/1"] {
        let (status, _) = request(&webmail, "GET", uri, &cookie).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
    for uri in ["/read/ALL/0", "/read/ALL", "/read/ALL//1", "/attachment/x/ALL/1"] {
        let (status, _) = request(&webmail, "GET", uri, &cookie).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
    }
}

#[tokio::test]
async fn a_page_links_to_the_messages_before_and_after_it_by_area_and_number() {
    let (webmail, cookie) = webmail_as("W1AW", Roles::default()).await;
    let (_, body) = request(&webmail, "GET", "/read/ALL/1", &cookie).await;
    assert!(body.contains("<h2>Message /ALL/1</h2>"), "{body}");
    assert!(body.contains("<a href=\"/webmail/read/W1AW/1\">"), "{body}");
}

#[tokio::test]
async fn the_sent_page_lists_what_the_caller_sent_by_its_number_there() {
    let (webmail, cookie) = webmail_as("N7LEM", Roles::default()).await;
    let (status, body) = request(&webmail, "GET", "/sent", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    for expected in [
        "<h2>Sent</h2>",
        "<a href=\"/webmail/read/N7LEM/SENT/1\">/N7LEM/SENT/1</a>",
        "<a href=\"/webmail/read/N7LEM/SENT/1\">For W1AW only</a>",
        "<a href=\"/webmail/read/N7LEM/SENT/2\">/N7LEM/SENT/2</a>",
        "<a href=\"/webmail/read/N7LEM/SENT/2\">For everyone</a>",
    ] {
        assert!(body.contains(expected), "{expected}\n{body}");
    }
    let (_, body) = request(&webmail, "GET", "/sent?type=B", &cookie).await;
    assert!(!body.contains("For W1AW only"), "{body}");
    assert!(body.contains("For everyone"), "{body}");
    let (webmail, cookie) = webmail_as("W1AW", Roles::default()).await;
    let (_, body) = request(&webmail, "GET", "/sent", &cookie).await;
    assert!(body.contains("(no messages)"), "{body}");
}

#[tokio::test]
async fn the_list_names_a_message_once_under_its_addressees_area() {
    let (webmail, cookie) = webmail_as("N7LEM", Roles::default()).await;
    let (_, body) = request(&webmail, "GET", "/list", &cookie).await;
    for expected in [
        "<a href=\"/webmail/read/W1AW/1\">/W1AW/1</a>",
        "<a href=\"/webmail/read/ALL/1\">/ALL/1</a>",
    ] {
        assert!(body.contains(expected), "{expected}\n{body}");
    }
    assert!(!body.contains("SENT"), "{body}");
}

#[tokio::test]
async fn a_message_read_in_the_sent_area_links_to_those_beside_it_there() {
    let (webmail, cookie) = webmail_as("N7LEM", Roles::default()).await;
    let (_, body) = request(&webmail, "GET", "/read/N7LEM/SENT/2", &cookie).await;
    for expected in [
        "<h2>Message /N7LEM/SENT/2</h2>",
        "the public body",
        "<a href=\"/webmail/read/N7LEM/SENT/1\">",
        "<a href=\"/webmail/reply/N7LEM/SENT/2\">",
        "<a href=\"/webmail/attachment/0/N7LEM/SENT/2\">",
    ] {
        assert!(body.contains(expected), "{expected}\n{body}");
    }
    let (status, _) = request(&webmail, "GET", "/attachment/0/N7LEM/SENT/1", &cookie).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn anothers_sent_area_has_nothing_for_anyone_but_the_sysop() {
    for caller in ["W1AW", "VK2DOT"] {
        let (webmail, cookie) = webmail_as(caller, Roles::default()).await;
        for uri in ["/read/N7LEM/SENT/1", "/read/N7LEM/SENT/2", "/reply/N7LEM/SENT/2"] {
            let (status, body) = request(&webmail, "GET", uri, &cookie).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            assert!(body.contains("Message not found"), "{caller} {uri}: {body}");
        }
        for uri in ["/display-text/N7LEM/SENT/2", "/attachment/0/N7LEM/SENT/2"] {
            let (status, _) = request(&webmail, "GET", uri, &cookie).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{caller} {uri}");
        }
    }
    let (webmail, cookie) = webmail_as("KZ2X", Role::Sysop.into()).await;
    let (_, body) = request(&webmail, "GET", "/read/N7LEM/SENT/1", &cookie).await;
    assert!(body.contains("<h2>Message /N7LEM/SENT/1</h2>"), "{body}");
    assert!(body.contains("the private body"), "{body}");
}

#[tokio::test]
async fn a_message_deleted_in_the_sent_area_is_killed() {
    let (ts, webmail, cookie) = webmail_station("N7LEM", Roles::default()).await;
    let (status, _) = request(&webmail, "POST", "/delete/N7LEM/SENT/1", &cookie).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(
        ts.messagesd.messages.get_header(message::Id(1), Requester::Station).await.unwrap().killed
    );
}

#[tokio::test]
async fn a_user_may_not_delete_a_bulletin_they_did_not_send() {
    let (ts, webmail, cookie) = webmail_station("VK2DOT", Roles::default()).await;
    let (status, body) = request(&webmail, "POST", "/delete/ALL/1", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Not authorized to delete this message"), "{body}");
    assert!(
        !ts.messagesd.messages.get_header(message::Id(2), Requester::Station).await.unwrap().killed
    );
}

#[tokio::test]
async fn a_get_of_the_logout_path_is_refused_and_the_session_goes_on() {
    let (webmail, cookie) = webmail_as("VK2DOT", Roles::default()).await;
    let (status, _) = request(&webmail, "GET", "/logout", &cookie).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    let (_, body) = request(&webmail, "GET", "/list", &cookie).await;
    assert!(body.contains("For everyone"), "{body}");
}

#[tokio::test]
async fn a_post_to_the_logout_path_ends_the_session() {
    let (webmail, cookie) = webmail_as("VK2DOT", Roles::default()).await;
    let (status, _) = request(&webmail, "POST", "/logout", &cookie).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (_, body) = request(&webmail, "GET", "/list", &cookie).await;
    assert!(body.contains("WebMail Login"), "{body}");
}

#[tokio::test]
async fn a_session_whose_user_is_no_longer_sysop_does_not_read_anothers_message() {
    let (ts, webmail, cookie) = webmail_station("KZ2X", Role::Sysop.into()).await;
    let (_, body) = request(&webmail, "GET", "/read/W1AW/1", &cookie).await;
    assert!(body.contains("the private body"), "{body}");
    ts.users.auth.revoke(&who("KZ2X"), Role::Sysop).await.unwrap();
    let (status, body) = request(&webmail, "GET", "/read/W1AW/1", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Not authorized to read this message"), "{body}");
}

#[tokio::test]
async fn a_session_ends_when_its_user_is_disabled() {
    let (ts, webmail, cookie) = webmail_station("KZ2X", Roles::default()).await;
    ts.users.auth.set_flags(&who("KZ2X"), Flags::DISABLED).await.unwrap();
    let (status, _) = request(&webmail, "GET", "/WMFile/Std/style.css", &cookie).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    ts.users.auth.set_flags(&who("KZ2X"), Flags::empty()).await.unwrap();
    let (status, body) = request(&webmail, "GET", "/list", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("<p class=\"error\">Session expired</p>"), "{body}");
}

#[tokio::test]
async fn a_session_is_unavailable_and_goes_on_while_userd_does_not_answer() {
    let (ts, _cancel) = testkit::messagesd::spawn_station();
    let nowhere = urf::dial::Address::Unix("/nonexistent/userd.sock".into());
    let away = webmail_state(&ts, userd_client::Client::at(&nowhere).auth);
    let key = away.sessions.lock().unwrap().create(&who("KZ2X"));
    let cookie = format!("webmail_session={key}");
    let answering = WebMailState { auth: ts.users.auth.clone(), ..away.clone() };
    let away = routes(away);
    for uri in ["/compose", "/WMFile/Std/style.css"] {
        let (status, _) = request(&away, "GET", uri, &cookie).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}");
    }
    let (status, body) = request(&routes(answering), "GET", "/compose", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("action=\"/webmail/compose\""), "{body}");
}

async fn five_minutes_pass() {
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(300)).await;
    tokio::time::resume();
}

#[tokio::test]
async fn thirty_minutes_of_the_lists_own_reloads_end_a_session() {
    let (webmail, cookie) = webmail_as("KZ2X", Roles::default()).await;
    for _ in 0..5 {
        five_minutes_pass().await;
        let (_, body) = request(&webmail, "GET", "/list?type=B&reload=1", &cookie).await;
        assert!(body.contains("For everyone"), "{body}");
    }
    five_minutes_pass().await;
    let (status, body) = request(&webmail, "GET", "/list?type=B&reload=1", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("<p class=\"error\">Session expired</p>"), "{body}");
}

#[tokio::test]
async fn a_request_the_user_makes_starts_the_thirty_minutes_again() {
    let (webmail, cookie) = webmail_as("KZ2X", Roles::default()).await;
    for uri in ["/list?reload=1", "/list", "/list?reload=1", "/list?reload=1"] {
        five_minutes_pass().await;
        five_minutes_pass().await;
        let (_, body) = request(&webmail, "GET", uri, &cookie).await;
        assert!(body.contains("For everyone"), "{uri}: {body}");
    }
}

#[tokio::test]
async fn only_the_webscript_reloads_a_list_and_it_marks_the_request() {
    let (webmail, cookie) = webmail_as("KZ2X", Roles::default()).await;
    for uri in ["/list", "/sent"] {
        let (_, body) = request(&webmail, "GET", uri, &cookie).await;
        assert!(body.contains("<script src=\"/webmail/webscript.js\"></script>"), "{uri}: {body}");
        assert!(!body.contains("http-equiv=\"refresh\""), "{uri}: {body}");
    }
    let (_, script) = request(&webmail, "GET", "/webscript.js", "").await;
    assert_eq!(
        script,
        r"// WebMail client-side helpers
// Auto-refresh the message list every 300 seconds.
(function() {
    if (/^\/webmail\/(list|sent)$/.test(window.location.pathname)) {
        setTimeout(function() {
            const marked = new URL(window.location.href);
            marked.searchParams.set('reload', '1');
            window.location.replace(marked);
        }, 300000);
    }
})();
"
    );
}

#[tokio::test]
async fn every_page_of_a_session_logs_out_with_a_form_and_not_a_link() {
    let (webmail, cookie) = webmail_as("VK2DOT", Roles::default()).await;
    for uri in [
        "/list",
        "/sent",
        "/read/ALL/1",
        "/compose",
        "/reply/ALL/1",
        "/forward/ALL/1",
        "/read/W1AW/1",
    ] {
        let (status, body) = request(&webmail, "GET", uri, &cookie).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(
            body.contains(
                "<form method=\"POST\" action=\"/webmail/logout\" style=\"display:inline\">\
                 <input type=\"submit\" value=\"Logout\"></form>"
            ),
            "{uri}: {body}"
        );
        assert!(!body.contains("href=\"/webmail/logout\""), "{uri}: {body}");
    }
}

#[tokio::test]
async fn reading_a_bulletin_does_not_mark_it_read() {
    let (ts, webmail, cookie) = webmail_station("VK2DOT", Roles::default()).await;
    let (status, body) = request(&webmail, "GET", "/read/ALL/1", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("the public body"), "{body}");
    assert_eq!(
        ts.messagesd.messages.get_header(message::Id(2), Requester::Station).await.unwrap().read_at,
        None
    );
}

async fn new_to(ts: &testkit::messagesd::TestStation, call: &str) -> Vec<u32> {
    let scope = Scope { requester: Requester::User(who(call)), killed: false };
    let new = ts.messagesd.messages.select(&message::Selection::New, &scope).await.unwrap();
    new.iter().map(|entry| entry.header.id.0).collect()
}

#[tokio::test]
async fn a_personal_message_shown_to_its_addressee_is_marked_read_and_seen() {
    let (ts, webmail, cookie) = webmail_station("W1AW", Roles::default()).await;
    assert_eq!(new_to(&ts, "W1AW").await, [1, 2]);
    let (status, _) = request(&webmail, "GET", "/read/W1AW/1", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    let header =
        ts.messagesd.messages.get_header(message::Id(1), Requester::Station).await.unwrap();
    assert_eq!(header.read_at, Some(jiff::Timestamp::constant(1_700_000_000, 0)));
    assert_eq!(new_to(&ts, "W1AW").await, [2]);
}

#[tokio::test]
async fn a_personal_message_shown_to_the_sysop_is_not_marked_read() {
    let (ts, webmail, cookie) = webmail_station("KZ2X", Role::Sysop.into()).await;
    let (_, body) = request(&webmail, "GET", "/read/W1AW/1", &cookie).await;
    assert!(body.contains("the private body"), "{body}");
    let header =
        ts.messagesd.messages.get_header(message::Id(1), Requester::Station).await.unwrap();
    assert_eq!(header.read_at, None);
}

#[tokio::test]
async fn a_user_may_not_delete_a_personal_message_of_anothers() {
    let (ts, webmail, cookie) = webmail_station("VK2DOT", Roles::default()).await;
    let (status, body) = request(&webmail, "POST", "/delete/W1AW/1", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Not authorized to delete this message"), "{body}");
    let header =
        ts.messagesd.messages.get_header(message::Id(1), Requester::Station).await.unwrap();
    assert!(!header.killed);
}

#[tokio::test]
async fn a_number_that_the_area_does_not_have_is_not_deleted() {
    let (webmail, cookie) = webmail_as("KZ2X", Role::Sysop.into()).await;
    for uri in ["/delete/ALL/2", "/delete/WX/1"] {
        let (status, body) = request(&webmail, "POST", uri, &cookie).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(body.contains("Message not found"), "{uri}: {body}");
    }
}

#[tokio::test]
async fn a_message_composed_is_stored_from_its_sender_who_has_seen_it() {
    let (ts, router, cookie) = webmail_station("KZ2X", Roles::default()).await;
    let (content_type, body) = build_multipart_body(&[
        ("to", None, b"W1AW"),
        ("subject", None, b"Lunch"),
        ("body", None, b"At noon"),
        ("msg_type", None, b"P"),
    ]);
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/compose")
        .header("cookie", cookie)
        .header("content-type", content_type)
        .body(Body::from(body))
        .unwrap();
    let response = router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let sent = ts.messagesd.messages.get_header(message::Id(3), Requester::Station).await.unwrap();
    assert_eq!((sent.from.to_bstring(), sent.subject), ("KZ2X".into(), "Lunch".into()));
    assert_eq!(new_to(&ts, "KZ2X").await, [2]);
    assert_eq!(new_to(&ts, "W1AW").await, [1, 2, 3]);
}

async fn compose(router: &Router, cookie: &str, parts: &[(&str, Option<&str>, &[u8])]) {
    let (content_type, body) = build_multipart_body(parts);
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/compose")
        .header("cookie", cookie)
        .header("content-type", content_type)
        .body(Body::from(body))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn what_a_form_sends_is_stored_as_its_octets() {
    let (ts, router, cookie) = webmail_station("KZ2X", Roles::default()).await;
    let bulletin: [(&[u8], &[u8], &[u8]); 2] = [
        (b"M\xC3\x9CLLER", b"\xC3\x89t\xC3\xA9", b"\xC3\x87a va ?"),
        (b"M\xDCLLER", b"\xC9t\xE9", b"\xC7a va ?"),
    ];
    for (id, (to, subject, body)) in (3..).map(message::Id).zip(bulletin) {
        compose(
            &router,
            &cookie,
            &[
                ("to", None, to),
                ("subject", None, subject),
                ("body", None, body),
                ("msg_type", None, b"B"),
            ],
        )
        .await;
        let messages = &ts.messagesd.messages;
        let sent = messages.get_header(id, Requester::Station).await.unwrap();
        assert_eq!(sent.dst, message::testing::station(to, ""));
        assert_eq!(sent.subject, subject.into());
        assert_eq!(messages.read_body(id, Requester::Station).await.unwrap(), body);
    }
}

async fn station_with_a_bulletin_in_latin_1() -> (testkit::messagesd::TestStation, Router, String) {
    let (ts, router, cookie) = webmail_station("VK2DOT", Roles::default()).await;
    let mut new = message::testing::new_message(
        message::Type::Bulletin,
        "N7LEM",
        "ALL",
        "",
        jiff::Timestamp::UNIX_EPOCH,
    );
    new.dst = message::testing::station(b"M\xDCLLER", "");
    new.subject = b"Tr\xE8s bien".into();
    new.attachments = vec![urf_mail::Attachment::octet_stream(b"\xE9t\xE9.bin".into(), vec![1, 2])];
    ts.store.messages.create_message(new, b"\xC7a va ?").unwrap();
    (ts, router, cookie)
}

#[tokio::test]
async fn a_message_that_is_not_utf_8_is_shown_in_the_configured_character_set() {
    let (_ts, webmail, cookie) = station_with_a_bulletin_in_latin_1().await;
    for (uri, shown) in [
        (
            "/read/M%25DCLLER/1",
            &[
                "<h2>Message /MÜLLER/1</h2>",
                "<td>MÜLLER</td>",
                "<td>Très bien</td>",
                "<div class=\"msg-body\">Ça va ?</div>",
                "<a href=\"/webmail/attachment/0/M%25DCLLER/1\">été.bin</a>",
            ][..],
        ),
        ("/reply/M%25DCLLER/1", &["value=\"Re: Très bien\"", "&gt; Ça va ?</textarea>"]),
        (
            "/forward/M%25DCLLER/1",
            &[
                "value=\"FW: Très bien\"",
                "---- Forwarded message from N7LEM ----\nÇa va ?\n---- End forwarded message ----",
            ],
        ),
    ] {
        let (status, page) = request(&webmail, "GET", uri, &cookie).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        for expected in shown {
            assert!(page.contains(expected), "{uri}: {expected}\n{page}");
        }
    }
    let (status, text) = request(&webmail, "GET", "/display-text/M%25DCLLER/1", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        text,
        "From: N7LEM\r\nTo: MÜLLER\r\nSubject: Très bien\r\nType: B\r\nDate: ---\r\n\r\nÇa va ?"
    );
}

#[tokio::test]
async fn a_file_whose_name_is_not_utf_8_is_downloaded_under_the_name_that_is_shown() {
    let (_ts, webmail, cookie) = station_with_a_bulletin_in_latin_1().await;
    let request = axum::http::Request::builder()
        .uri("/attachment/0/M%25DCLLER/1")
        .header("cookie", cookie)
        .body(Body::empty())
        .unwrap();
    let response = webmail.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()["content-disposition"],
        "attachment; filename=\"t.bin\"; filename*=UTF-8''%C3%A9t%C3%A9.bin"
    );
}

#[tokio::test]
async fn a_list_is_filtered_by_the_addresses_as_they_are_shown() {
    let (_ts, webmail, cookie) = station_with_a_bulletin_in_latin_1().await;
    let (status, page) = request(&webmail, "GET", "/list?filter=%C3%9Cller", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("Très bien"), "{page}");
    assert!(!page.contains("For everyone"), "{page}");
}

#[tokio::test]
async fn a_message_composed_with_line_breaks_in_its_subject_has_a_subject_of_one_line() {
    let (ts, router, cookie) = webmail_station("KZ2X", Roles::default()).await;
    let (content_type, body) = build_multipart_body(&[
        ("to", None, b"W1AW"),
        ("subject", None, b"x\r/EX\rK 1"),
        ("body", None, b"At noon"),
    ]);
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/compose")
        .header("cookie", cookie)
        .header("content-type", content_type)
        .body(Body::from(body))
        .unwrap();
    let response = router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let sent = ts.messagesd.messages.get_header(message::Id(3), Requester::Station).await.unwrap();
    assert_eq!(sent.subject.as_bstr(), "x /EX K 1");
}

async fn composed_to(to: &[u8]) -> (StatusCode, String, usize) {
    let (ts, router, cookie) = webmail_station("KZ2X", Roles::default()).await;
    let (content_type, body) = build_multipart_body(&[
        ("to", None, to),
        ("subject", None, b"Lunch"),
        ("body", None, b"At noon"),
    ]);
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/compose")
        .header("cookie", cookie)
        .header("content-type", content_type)
        .body(Body::from(body))
        .unwrap();
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let page = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let page = String::from_utf8(page.to_vec()).unwrap();
    (status, page, ts.store.messages.all_headers().unwrap().len())
}

#[tokio::test]
async fn a_message_composed_to_an_addressee_with_a_line_break_in_it_is_refused() {
    let (status, page, stored) = composed_to(b"ALL\rK 1").await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains(r"&quot;ALL\rK 1&quot; is not an addressee"), "{page}");
    assert_eq!(stored, 2);
}

#[tokio::test]
async fn a_message_composed_to_an_address_with_an_ssid_is_refused() {
    let (status, page, stored) = composed_to(b"k1abc-7").await;
    assert_eq!(status, StatusCode::OK);
    let refused = "Mail goes to a callsign, and &quot;K1ABC-7&quot; has an SSID";
    assert!(page.contains(refused), "{page}");
    assert_eq!(stored, 2);
}

#[tokio::test]
async fn a_message_composed_to_nobody_is_refused() {
    let (status, page, stored) = composed_to(b" ").await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("Recipient (To) is required"), "{page}");
    assert_eq!(stored, 2);
}

/// Build a raw multipart/form-data body from a list of parts.
///
/// Each part is `(field_name, optional_filename, data)`.
fn build_multipart_body(parts: &[(&str, Option<&str>, &[u8])]) -> (String, Vec<u8>) {
    let boundary = "----TestBoundary12345";
    let mut body = Vec::new();
    for (name, filename, data) in parts {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        if let Some(fname) = filename {
            body.extend_from_slice(
                format!(
                    "Content-Disposition: form-data; name=\"{name}\"; filename=\"{fname}\"\r\n\
                         Content-Type: application/octet-stream\r\n\r\n"
                )
                .as_bytes(),
            );
        } else {
            body.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
            );
        }
        body.extend_from_slice(data);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    let content_type = format!("multipart/form-data; boundary={boundary}");
    (content_type, body)
}

async fn test_parse(parts: &[(&str, Option<&str>, &[u8])]) -> Result<ComposeFields, String> {
    let (content_type, body) = build_multipart_body(parts);
    parse_body(content_type, body).await
}

async fn parse_body(content_type: String, body: Vec<u8>) -> Result<ComposeFields, String> {
    let mut request = axum::http::Request::builder()
        .method("POST")
        .uri("/compose")
        .header("content-type", content_type)
        .body(Body::from(body))
        .unwrap();
    axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024).apply(&mut request);
    let multipart = Multipart::from_request(request, &()).await.unwrap();
    parse_compose_multipart(multipart).await.map_err(|e| e.to_string())
}

#[tokio::test]
async fn compose_parse_all_fields() {
    let fields = test_parse(&[
        ("to", None, b"W1AW@BBS"),
        ("subject", None, b"Hello"),
        ("body", None, b"Message body"),
        ("msg_type", None, b"P"),
        ("bid", None, b"12345_N7LEM"),
    ])
    .await
    .unwrap();

    assert_eq!(fields.to, "W1AW@BBS");
    assert_eq!(fields.subject, "Hello");
    assert_eq!(fields.body, "Message body");
    assert_eq!(fields.msg_type, Some(message::Type::Personal));
    assert_eq!(fields.bid, "12345_N7LEM");
    assert!(fields.attachments.is_empty());
}

#[tokio::test]
async fn a_message_type_that_is_not_a_letter_of_the_three_is_refused() {
    let err = test_parse(&[("to", None, b"W1AW"), ("msg_type", None, b"X")]).await.unwrap_err();
    assert_eq!(err, "Message type \"X\" is not B, P or T");
    let fields = test_parse(&[("to", None, b"W1AW"), ("msg_type", None, b"")]).await.unwrap();
    assert_eq!(fields.msg_type, None);
}

#[tokio::test]
async fn compose_parse_with_attachment() {
    let fields = test_parse(&[
        ("to", None, b"W1AW"),
        ("subject", None, b"Test"),
        ("body", None, b"Body"),
        ("attachment", Some("test.txt"), b"file contents"),
    ])
    .await
    .unwrap();

    assert_eq!(fields.attachments.len(), 1);
    assert_eq!(fields.attachments[0].name.as_bstr(), "test.txt");
    assert_eq!(fields.attachments[0].content_type, "application/octet-stream");
    assert_eq!(fields.attachments[0].data.len(), b"file contents".len());
}

#[tokio::test]
async fn compose_parse_empty_attachment_skipped() {
    let fields = test_parse(&[
        ("to", None, b"W1AW"),
        ("subject", None, b"Test"),
        ("body", None, b"Body"),
        ("attachment", Some("empty.txt"), b""),
    ])
    .await
    .unwrap();

    assert!(fields.attachments.is_empty());
}

#[tokio::test]
async fn compose_parse_attachment_no_filename_skipped() {
    let fields = test_parse(&[
        ("to", None, b"W1AW"),
        ("subject", None, b"Test"),
        ("body", None, b"Body"),
        ("attachment", Some(""), b"data"),
    ])
    .await
    .unwrap();

    assert!(fields.attachments.is_empty());
}

#[tokio::test]
async fn a_form_with_an_attachment_whose_name_is_missing_or_not_utf_8_is_refused() {
    for parameter in [&b"; filename=\"\xE9t\xE9.bin\""[..], b""] {
        let body = [
            b"--b\r\nContent-Disposition: form-data; name=\"attachment\"",
            parameter,
            b"\r\nContent-Type: application/octet-stream\r\n\r\ndata\r\n--b--\r\n",
        ]
        .concat();
        let refused = parse_body("multipart/form-data; boundary=b".to_owned(), body).await;
        assert_eq!(
            refused.unwrap_err(),
            "The name of an attachment is missing or is not UTF-8",
            "{}",
            parameter.escape_ascii()
        );
    }
}

#[tokio::test]
async fn compose_parse_too_many_attachments() {
    let mut parts: Vec<(&str, Option<&str>, &[u8])> =
        vec![("to", None, b"W1AW"), ("subject", None, b"Test"), ("body", None, b"Body")];
    // Add MAX_ATTACHMENT_COUNT + 1 attachments
    let filenames: Vec<String> =
        (0..=MAX_ATTACHMENT_COUNT).map(|i| format!("file{i}.txt")).collect();
    for fname in &filenames {
        parts.push(("attachment", Some(fname.as_str()), b"data"));
    }

    let result = test_parse(&parts).await;
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("Too many attachments"));
}

#[tokio::test]
async fn compose_parse_attachment_too_large() {
    let big = vec![0u8; MAX_ATTACHMENT_SIZE + 1];
    let parts: Vec<(&str, Option<&str>, &[u8])> = vec![
        ("to", None, b"W1AW"),
        ("subject", None, b"Test"),
        ("body", None, b"Body"),
        ("attachment", Some("big.bin"), &big),
    ];

    let result = test_parse(&parts).await;
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("exceeds maximum size"));
}

#[tokio::test]
async fn compose_parse_total_attachment_size_exceeded() {
    // Use attachments just under the per-file limit but exceeding total
    let chunk_size = MAX_ATTACHMENT_SIZE;
    let count = (MAX_TOTAL_ATTACHMENT_SIZE / chunk_size) + 1;
    let chunk = vec![0u8; chunk_size];

    let mut parts: Vec<(&str, Option<&str>, &[u8])> =
        vec![("to", None, b"W1AW"), ("subject", None, b"Test"), ("body", None, b"Body")];
    let filenames: Vec<String> = (0..count).map(|i| format!("chunk{i}.bin")).collect();
    for fname in &filenames {
        parts.push(("attachment", Some(fname.as_str()), &chunk));
    }

    let result = test_parse(&parts).await;
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("Total attachment size exceeds"));
}

#[test]
fn each_refusal_answers_with_its_status() {
    use axum::response::IntoResponse;
    use messagesd_client::Refusal;
    let seven = message::Id(7);
    let status = |refusal: Refusal| Error::Messages(refusal.into()).into_response().status();
    assert_eq!(status(Refusal::NotFound(seven)), StatusCode::NOT_FOUND);
    assert_eq!(status(Refusal::NoneAt(message::testing::name("ALL/2"))), StatusCode::NOT_FOUND);
    assert_eq!(status(Refusal::NoAttachment { id: seven, index: 1 }), StatusCode::NOT_FOUND);
    assert_eq!(status(Refusal::NotYours(seven)), StatusCode::FORBIDDEN);
    assert_eq!(status(Refusal::WrongState(seven)), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn webmail_refuses_an_email_address_without_an_isp_gateway() {
    let (ts, router, cookie) = webmail_station("N7LEM", Roles::default()).await;
    let (content_type, body) = build_multipart_body(&[
        ("to", None, b"SMTP:John.Doe@Example.com"),
        ("subject", None, b"Hi"),
        ("body", None, b"text"),
        ("msg_type", None, b"P"),
    ]);
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/compose")
        .header("cookie", cookie)
        .header("content-type", content_type)
        .body(Body::from(body))
        .unwrap();
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let page = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let page = String::from_utf8_lossy(&page);

    assert_eq!(status, StatusCode::OK);
    assert!(
        page.contains("<p class=\"error\">Internet mail is not configured on this BBS</p>"),
        "{page}"
    );
    assert_eq!(ts.messagesd.messages.message_count().await.unwrap(), 2, "nothing is stored");
}

#[tokio::test]
async fn webmail_refuses_a_bid_longer_than_twelve_characters() {
    let (ts, router, cookie) = webmail_station("N7LEM", Roles::default()).await;
    let (content_type, body) = build_multipart_body(&[
        ("to", None, b"ALL"),
        ("subject", None, b"Hi"),
        ("body", None, b"text"),
        ("msg_type", None, b"B"),
        ("bid", None, b"1234567_N7LEM"),
    ]);
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/compose")
        .header("cookie", cookie)
        .header("content-type", content_type)
        .body(Body::from(body))
        .unwrap();
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let page = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let page = String::from_utf8_lossy(&page);

    assert_eq!(status, StatusCode::OK);
    assert!(
        page.contains(
            "<p class=\"error\">A BID is at most twelve characters and has no spaces</p>"
        ),
        "{page}"
    );
    assert_eq!(ts.messagesd.messages.message_count().await.unwrap(), 2, "nothing is stored");
}

#[tokio::test]
async fn a_station_with_no_bbs_says_so_to_a_user_who_logs_in() {
    for (bbs, says_so) in [(None, true), (Some(urf_config::MailConfig::default()), false)] {
        let mut config = urf_config::testing::config();
        config.services.get_or_insert_with(Default::default).bbs = bbs;
        let (ts, _cancel) = testkit::messagesd::spawn_station_with_config(config);
        ts.users.auth.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        let webmail = super::router(crate::test_util::state_for(&ts));
        let response = webmail.clone().oneshot(login_request(false)).await.unwrap();
        let cookie = response.headers().get("set-cookie").unwrap().to_str().unwrap();
        let (status, page) = request(&webmail, "GET", "/list", cookie).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page.contains("This station runs no BBS"), says_so, "{page}");
    }
}
