// SPDX-License-Identifier: ISC

use jiff::{SignedDuration, Timestamp};
use messagesd_client::message::Requester;
use messagesd_client::traffic::{Act, Disposition, Kind, Line};
use urf_mail::message::testing::new_message;

use super::*;

const NOW: Timestamp = Timestamp::constant(1_700_000_000, 0);

fn w1aw() -> Requester {
    Requester::Handler(who("W1AW"))
}

async fn arrives(
    ts: &testkit::messagesd::TestStation,
    subject: &str,
    hours_ago: i64,
) -> message::Id {
    let created = NOW - SignedDuration::from_hours(hours_ago);
    let new = new_message(message::Type::Traffic, "KZ2X", "19147", subject, created);
    let id = ts.store.messages.create_message(new, "GREETINGS X BOB").unwrap();
    ts.messagesd.forward().route_pending().await.unwrap();
    id
}

fn shown(page: &str) -> &str {
    let from = page.find("<h2>Traffic</h2>").expect("the report's heading");
    let to = page.rfind("</table>").map(|at| at + "</table>".len()).expect("a table");
    &page[from..to]
}

#[tokio::test]
async fn the_traffic_page_reports_this_month_so_far_to_anyone_who_has_logged_in() {
    let (ts, webmail, cookie) = webmail_station("N7LEM", Roles::default()).await;
    let first = arrives(&ts, "PHILADELPHIA 215 555", 49).await;
    arrives(&ts, "PITTSBURGH 412 555", 5).await;
    let traffic = &ts.messagesd.traffic;
    let returned =
        Disposition { kind: Kind::Returned, line: Line::parse("no such street").unwrap() };
    for act in [Act::Claimed, Act::Disposed(returned), Act::Done] {
        traffic.record(first, &act, w1aw()).await.unwrap();
    }

    let (status, page) = request(&webmail, "GET", "/traffic", &cookie).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        shown(&page),
        "<h2>Traffic</h2>\
         <form method=\"GET\" action=\"/webmail/traffic\">\
         <label>First day:</label><input type=\"date\" name=\"first\" value=\"2023-11-01\">\
         <label>Last day:</label><input type=\"date\" name=\"last\" value=\"2023-11-14\">\
         <br><input type=\"submit\" value=\"Show\"></form>\
         <h3>Waiting now</h3>\
         <table><tr><th>Claimed by</th><th>Radiograms</th><th>Oldest</th></tr>\
         <tr><td>Nobody</td><td>1</td><td>5h</td></tr></table>\
         <h3>From 2023-11-01 to 2023-11-14 UTC</h3>\
         <table><tr><th>Received</th><th>To partners</th><th>Done</th>\
         <th>Delivered</th><th>Forwarded</th><th>Rejected</th><th>Returned</th></tr>\
         <tr><td>2</td><td>0</td><td>1</td>\
         <td>0</td><td>0</td><td>0</td><td>1</td></tr></table>\
         <table><tr><th>Handler</th><th>Claimed</th><th>Unclaimed</th><th>Done</th>\
         <th>Delivered</th><th>Forwarded</th><th>Rejected</th><th>Returned</th></tr>\
         <tr><td>W1AW</td><td>1</td><td>0</td><td>1</td>\
         <td>0</td><td>0</td><td>0</td><td>1</td></tr></table>"
    );
    assert!(page.contains("<a href=\"/webmail/traffic\">Traffic</a>"), "{page}");
}

#[tokio::test]
async fn the_traffic_page_reports_the_days_it_is_given() {
    let (ts, webmail, cookie) = webmail_station("N7LEM", Roles::default()).await;
    arrives(&ts, "HARRISBURG 717 555", 24 * 20).await;
    for (days, received) in [("first=2023-10-01&last=2023-10-31", 1), ("first=&last=", 0)] {
        let (_, page) = request(&webmail, "GET", &format!("/traffic?{days}"), &cookie).await;
        let counts = format!("<tr><td>{received}</td><td>0</td><td>0</td>");
        assert!(page.contains(&counts), "{days}\n{page}");
        assert!(page.contains("<p>No handler took a step in the period.</p>"), "{page}");
    }
}

#[tokio::test]
async fn the_traffic_page_says_what_is_wrong_with_the_days() {
    let (webmail, cookie) = webmail_as("N7LEM", Roles::default()).await;
    for (days, why) in [
        ("first=2023-11-02&last=2023-11-01", "The first day is after the last"),
        ("first=2023-11-31", "&quot;2023-11-31&quot; is not a date"),
    ] {
        let (_, page) = request(&webmail, "GET", &format!("/traffic?{days}"), &cookie).await;
        assert!(page.contains(&format!("<p class=\"error\">{why}</p>")), "{days}\n{page}");
    }
}

#[tokio::test]
async fn the_traffic_page_says_that_nothing_waits() {
    let (webmail, cookie) = webmail_as("N7LEM", Roles::default()).await;
    let (_, page) = request(&webmail, "GET", "/traffic", &cookie).await;
    assert!(page.contains("<p>No radiogram waits for a handler.</p>"), "{page}");
}

#[tokio::test]
async fn the_traffic_page_is_not_shown_to_a_reader_who_has_not_logged_in() {
    let (webmail, _) = webmail_as("N7LEM", Roles::default()).await;
    let (_, page) = request(&webmail, "GET", "/traffic", "").await;
    assert!(page.contains("<h2>WebMail Login</h2>"), "{page}");
}
