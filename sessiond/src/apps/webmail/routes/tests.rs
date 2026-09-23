// SPDX-License-Identifier: MIT

use super::*;
use crate::test_util::who;
use std::fmt::Write as _;
use tower::ServiceExt;

fn ts(secs: i64) -> jiff::Timestamp {
    jiff::Timestamp::from_second(secs).unwrap()
}

fn webmail_as(caller: &str, sysop: bool) -> (Router, String) {
    let (_ts, router, cookie) = webmail_station(caller, sysop);
    (router, cookie)
}

fn webmail_station(
    caller: &str,
    sysop: bool,
) -> (crate::apps::test_helpers::TestStation, Router, String) {
    let (ts, _cancel) = crate::apps::test_helpers::spawn_station();
    let header = |msg_type, to: &str, subject: &str| {
        let mut header = crate::test_util::header(
            0,
            msg_type,
            "N7LEM",
            to,
            subject,
            jiff::Timestamp::UNIX_EPOCH,
        );
        header.attachments = vec![message::Attachment {
            name: "note.txt".into(),
            content_type: "text/plain".into(),
            size: 4,
        }];
        header
    };
    let personal = ts
        .messages
        .create_message_with_attachments(
            header(message::Type::Personal, "W1AW", "For W1AW only"),
            "the private body",
            &[b"note".to_vec()],
        )
        .unwrap();
    assert_eq!(personal, message::Id(1));
    let bulletin = ts
        .messages
        .create_message_with_attachments(
            header(message::Type::Bulletin, "ALL", "For everyone"),
            "the public body",
            &[b"note".to_vec()],
        )
        .unwrap();
    assert_eq!(bulletin, message::Id(2));

    let sessions = Arc::new(Mutex::new(SessionStore::new(StdRng::from_entropy())));
    let proven = if sysop { Proven::Sysop } else { Proven::Callsign };
    let key = sessions.lock().unwrap().create(&who(caller), proven);
    let auth = ts.auth.clone();
    let router = routes(WebMailState {
        node_id: "N7LEM".into(),
        data_dir: std::path::PathBuf::new(),
        messages: ts.messages.clone(),
        profiles: ts.profiles.clone(),
        wp: ts.wp.clone(),
        auth,
        bbs: Some((
            crate::apps::bbs::controller::tests_support::forward_for(
                &ts.messages,
                &ts.profiles,
                &ts.wp,
                &ts.hadr,
            ),
            crate::apps::bbs::controller::tests_support::bbs_config(),
        )),
        sessions,
        secure: false,
    });
    (ts, router, format!("webmail_session={key}"))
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

#[tokio::test]
async fn a_login_sets_a_session_cookie_that_is_secure_only_over_tls() {
    for (secure, expected) in [
        (false, "; HttpOnly; SameSite=Strict; Path=/webmail"),
        (true, "; HttpOnly; SameSite=Strict; Secure; Path=/webmail"),
    ] {
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station();
        ts.identity.set_password(&who("K1ABC"), "hunter2").await.unwrap();
        let router = routes(WebMailState {
            node_id: "N7LEM".into(),
            data_dir: std::path::PathBuf::new(),
            messages: ts.messages.clone(),
            profiles: ts.profiles.clone(),
            wp: ts.wp.clone(),
            auth: ts.auth.clone(),
            bbs: None,
            sessions: Arc::new(Mutex::new(SessionStore::new(StdRng::from_entropy()))),
            secure,
        });
        let request = axum::http::Request::builder()
            .method("POST")
            .uri("/login")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("call=k1abc&password=hunter2"))
            .unwrap();
        let response = router.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let cookie = response.headers().get("set-cookie").unwrap().to_str().unwrap();
        let (key, attributes) = cookie.split_once(';').unwrap();
        assert_eq!(key.len(), "webmail_session=".len() + 32, "{cookie}");
        assert_eq!(format!(";{attributes}"), expected, "secure={secure}");
    }
}

#[tokio::test]
async fn template_files_are_for_a_session_only() {
    let (webmail, cookie) = webmail_as("VK2DOT", false);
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
    let (webmail, cookie) = webmail_as("VK2DOT", false);
    for uri in ["/read/1", "/reply/1", "/forward/1"] {
        let (status, body) = request(&webmail, "GET", uri, &cookie).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(body.contains("Not authorized to read this message"), "{uri}: {body}");
        assert!(!body.contains("the private body"), "{uri}: {body}");
    }
    for uri in ["/display-text/1", "/attachment/1/0"] {
        let (status, body) = request(&webmail, "GET", uri, &cookie).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {body}");
    }
    let (_, body) = request(&webmail, "GET", "/list", &cookie).await;
    assert!(!body.contains("For W1AW only"), "{body}");
    assert!(body.contains("For everyone"), "{body}");
}

#[tokio::test]
async fn the_recipient_and_the_sysop_read_a_personal_message() {
    for (caller, sysop) in [("W1AW", false), ("N7LEM", false), ("VK2DOT", true)] {
        let (webmail, cookie) = webmail_as(caller, sysop);
        let (status, body) = request(&webmail, "GET", "/read/1", &cookie).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("the private body"), "{caller}: {body}");
        let (status, body) = request(&webmail, "GET", "/display-text/1", &cookie).await;
        assert_eq!(status, StatusCode::OK, "{caller}: {body}");
        let (status, _) = request(&webmail, "GET", "/attachment/1/0", &cookie).await;
        assert_eq!(status, StatusCode::OK, "{caller}");
        let (_, body) = request(&webmail, "GET", "/list", &cookie).await;
        assert!(body.contains("For W1AW only"), "{caller}: {body}");
    }
}

#[tokio::test]
async fn anyone_reads_a_bulletin() {
    let (webmail, cookie) = webmail_as("VK2DOT", false);
    let (status, body) = request(&webmail, "GET", "/read/2", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("the public body"), "{body}");
    let (status, _) = request(&webmail, "GET", "/attachment/2/0", &cookie).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_user_may_not_delete_a_bulletin_they_did_not_send() {
    let (ts, webmail, cookie) = webmail_station("VK2DOT", false);
    let (status, body) = request(&webmail, "POST", "/delete/2", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Not authorized to delete this message"), "{body}");
    assert!(!ts.messages.get_header(message::Id(2)).unwrap().unwrap().killed);
}

#[tokio::test]
async fn reading_a_bulletin_does_not_mark_it_read() {
    let (ts, webmail, cookie) = webmail_station("VK2DOT", false);
    let (status, body) = request(&webmail, "GET", "/read/2", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("the public body"), "{body}");
    assert_eq!(ts.messages.get_header(message::Id(2)).unwrap().unwrap().read_at, None);
}

#[test]
fn format_timestamp_epoch() {
    assert_eq!(format_timestamp(jiff::Timestamp::UNIX_EPOCH), "---");
}

#[test]
fn format_timestamp_known() {
    // 2024-01-15 00:00:00 UTC = 1705276800
    let s = format_timestamp(ts(1_705_276_800));
    assert!(s.starts_with("2024-01-15"));
}

#[test]
fn format_timestamp_next_day() {
    let s = format_timestamp(ts(86400));
    assert!(s.starts_with("1970-01-02"));
}

#[test]
fn to_mail_header_conversion() {
    let mut h = crate::test_util::header(
        42,
        message::Type::Personal,
        "N7LEM",
        "VK2DOT",
        "Test",
        jiff::Timestamp::UNIX_EPOCH,
    );
    h.body_length = 5;
    let mh = to_mail_header(&h);
    assert_eq!(mh.id, 42);
    assert_eq!(mh.msg_type, "P");
    assert_eq!(mh.status, "N");
    assert_eq!(mh.from, "N7LEM");
    assert_eq!(mh.to, "VK2DOT");
    assert_eq!(mh.subject, "Test");
}

#[test]
fn parse_to_at_simple_call() {
    let (call, at) = parse_to_at("VK2DOT");
    assert_eq!(call, "VK2DOT");
    assert_eq!(at, "");
}

#[test]
fn parse_to_at_with_bbs() {
    let (call, at) = parse_to_at("VK2DOT@VK2RZA.#SYD.NSW.AUS.OC");
    assert_eq!(call, "VK2DOT");
    assert_eq!(at, "VK2RZA.#SYD.NSW.AUS.OC");
}

#[test]
fn parse_to_at_lowercase() {
    let (call, at) = parse_to_at("n7lem@w1aw");
    assert_eq!(call, "N7LEM");
    assert_eq!(at, "W1AW");
}

#[test]
fn parse_to_at_empty() {
    let (call, at) = parse_to_at("");
    assert_eq!(call, "");
    assert_eq!(at, "");
}

#[test]
fn parse_to_at_at_only() {
    let (call, at) = parse_to_at("@BBS");
    assert_eq!(call, "");
    assert_eq!(at, "BBS");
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

/// Parse a multipart form body through a real axum router with a generous
/// body limit, so application-level size checks are exercised.
async fn test_parse(parts: &[(&str, Option<&str>, &[u8])]) -> Result<ComposeFields, String> {
    use axum::response::IntoResponse;
    use tower::ServiceExt;

    // Handler that exercises parse_compose_multipart and returns the
    // result as a simple text protocol: "OK" or "ERR:<message>".
    async fn handler(multipart: Multipart) -> impl IntoResponse {
        match parse_compose_multipart(multipart).await {
            Ok(f) => {
                // Encode fields as simple text lines for assertions.
                let mut out = format!(
                    "OK\nto={}\nsubject={}\nbody={}\nmsg_type={}\nbid={}\n",
                    f.to,
                    f.subject,
                    f.body,
                    f.msg_type.map_or(String::new(), |kind| kind.to_string()),
                    f.bid,
                );
                for att in &f.attachments {
                    let _ =
                        writeln!(out, "att={}|{}|{}", att.name, att.content_type, att.data.len());
                }
                (StatusCode::OK, out)
            }
            Err(e) => (StatusCode::BAD_REQUEST, format!("ERR:{e}")),
        }
    }

    let app = axum::Router::new()
        .route("/test", axum::routing::post(handler))
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024));

    let (content_type, body) = build_multipart_body(parts);
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/test")
        .header("content-type", content_type)
        .body(Body::from(body))
        .unwrap();

    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let body_bytes = axum::body::to_bytes(response.into_body(), 64 * 1024 * 1024).await.unwrap();
    let text = String::from_utf8_lossy(&body_bytes);

    if status == StatusCode::OK {
        // Parse the text protocol back into ComposeFields.
        let mut fields = ComposeFields {
            to: String::new(),
            subject: String::new(),
            body: String::new(),
            msg_type: None,
            bid: String::new(),
            attachments: Vec::new(),
        };
        for line in text.lines().skip(1) {
            if let Some(val) = line.strip_prefix("to=") {
                fields.to = val.to_string();
            } else if let Some(val) = line.strip_prefix("subject=") {
                fields.subject = val.to_string();
            } else if let Some(val) = line.strip_prefix("body=") {
                fields.body = val.to_string();
            } else if let Some(val) = line.strip_prefix("msg_type=") {
                fields.msg_type = val.chars().next().and_then(message::Type::from_char);
            } else if let Some(val) = line.strip_prefix("bid=") {
                fields.bid = val.to_string();
            } else if let Some(val) = line.strip_prefix("att=") {
                let parts: Vec<&str> = val.splitn(3, '|').collect();
                if parts.len() == 3 {
                    let size: usize = parts[2].parse().unwrap_or(0);
                    fields.attachments.push(crate::mail::Attachment::new(
                        parts[0].to_string(),
                        parts[1].to_string(),
                        vec![0u8; size],
                    ));
                }
            }
        }
        Ok(fields)
    } else {
        let msg = text.strip_prefix("ERR:").unwrap_or(&text);
        Err(msg.to_string())
    }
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

#[test]
fn a_list_filter_is_read_as_the_pages_spell_it_and_written_back_the_same() {
    for (spelled, filter) in [
        ("", ListFilter::All),
        ("B", ListFilter::B),
        ("P", ListFilter::P),
        ("T", ListFilter::T),
        ("Mine", ListFilter::Mine),
        ("toMe", ListFilter::ToMe),
        ("fromMe", ListFilter::FromMe),
    ] {
        let read: ListFilter = serde_json::from_value(serde_json::json!(spelled)).unwrap();
        assert_eq!(read, filter, "{spelled}");
        assert_eq!(filter.as_str(), spelled);
    }
    let read: ListFilter = serde_json::from_value(serde_json::json!("nonsense")).unwrap();
    assert_eq!(read, ListFilter::All);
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
    assert_eq!(fields.attachments[0].name, "test.txt");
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
    let status = |e: Error| e.into_response().status();
    assert_eq!(status(Error::Unauthorized), StatusCode::UNAUTHORIZED);
    assert_eq!(status(Error::NoBbs), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(status(Error::NotFound("message")), StatusCode::NOT_FOUND);
    assert_eq!(status(Error::NotYours), StatusCode::FORBIDDEN);
    assert_eq!(
        status(Error::Store(StoreError::NotFound(message::Id(7)))),
        StatusCode::INTERNAL_SERVER_ERROR
    );
}
