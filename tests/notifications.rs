//! The alert inbox: notifications for new and confirmed alerts, the unread
//! badge, marking as read, opening the source, paging and privacy.
//!
//! Alerts are recorded through the models directly; how the background
//! evaluation finds them is tested in `monitors.rs` and
//! `custom_patterns.rs`.

mod common;

use axum::http::StatusCode;
use chartmind::market::{Interval, Symbol};
use chartmind::models::custom_pattern::{self, CustomPattern, Definition};
use chartmind::models::monitor::{self, Monitor, NewAlert};
use chartmind::monitoring;
use chartmind::patterns::PatternKind;
use chartmind::patterns::conditions::{Combine, Condition, Rule};
use common::Client;
use sqlx::SqlitePool;

async fn new_client(name: &str) -> Client {
    // No test here fetches market data; the address is never contacted.
    Client::new(
        &format!("notifications-{name}"),
        &[("BINANCE_REST_URL", "http://127.0.0.1:9")],
    )
    .await
}

async fn make_monitor(db: &SqlitePool, user_id: i64) -> Monitor {
    monitor::create(
        db,
        user_id,
        Symbol::BtcUsdt,
        Interval::H1,
        &[PatternKind::DoubleTop],
    )
    .await
    .unwrap()
    .unwrap()
}

async fn make_custom(db: &SqlitePool, user_id: i64, name: &str) -> CustomPattern {
    let def = Definition {
        name: name.into(),
        symbol: Symbol::EthUsdt,
        interval: Interval::H4,
        rule: Rule {
            combine: Combine::Any,
            conditions: vec![Condition::BullishEngulfing],
        },
    };
    custom_pattern::create(db, user_id, &def)
        .await
        .unwrap()
        .unwrap()
}

fn developing(occurrence: i64) -> NewAlert {
    NewAlert {
        pattern: PatternKind::DoubleTop,
        confirmed: false,
        score: 60,
        occurrence_time: occurrence,
        start_time: occurrence,
        end_time: occurrence + 9_000,
        breakout_time: None,
        breakout_price: None,
        summary: "Score 60/100 (Moderate). Peak 1 100.00.".into(),
    }
}

async fn custom_alert(db: &SqlitePool, p: &CustomPattern, candle_time: i64) {
    let alert = custom_pattern::NewAlert {
        candle_time,
        close: 101.5,
        summary: "Condition met on the candle opened 2026-01-01 00:00 UTC (close 101.50)".into(),
    };
    assert!(custom_pattern::record_alert(db, p, &alert).await.unwrap());
}

async fn notification_ids(db: &SqlitePool, unread_only: bool) -> Vec<i64> {
    sqlx::query_scalar("SELECT id FROM notifications WHERE (? = 0 OR read_at IS NULL) ORDER BY id")
        .bind(unread_only)
        .fetch_all(db)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_inbox_requires_login() {
    let mut client = new_client("login").await;
    let res = client.get("/notifications").await;
    assert_eq!(res.status, StatusCode::SEE_OTHER);
    assert_eq!(res.location.as_deref(), Some("/login"));
    client.cleanup().await;
}

#[tokio::test]
async fn alerts_notify_and_show_an_unread_badge() {
    let mut client = new_client("notify").await;
    client.register("trader@example.com").await;
    let fresh = client.get("/dashboard").await;
    assert!(
        fresh.body.contains("Getting started"),
        "a new user is shown where to begin"
    );
    let empty = client.get("/notifications").await;
    assert!(empty.body.contains("You are all caught up"));
    assert!(!empty.body.contains(r#"class="badge""#));

    let db = client.db().clone();
    let m = make_monitor(&db, 1).await;
    monitor::record_alert(&db, &m, &developing(1_000))
        .await
        .unwrap();
    // The same occurrence again: no new alert, no new notification.
    monitor::record_alert(&db, &m, &developing(1_000))
        .await
        .unwrap();
    // It confirms: the alert is upgraded and the user is told.
    let confirmed = NewAlert {
        confirmed: true,
        breakout_time: Some(12_000),
        breakout_price: Some(95.5),
        end_time: 12_000,
        ..developing(1_000)
    };
    monitor::record_alert(&db, &m, &confirmed).await.unwrap();
    let p = make_custom(&db, 1, "Dip buy").await;
    custom_alert(&db, &p, 5_000).await;
    assert_eq!(notification_ids(&db, true).await.len(), 3);

    let dashboard = client.get("/dashboard").await;
    assert!(
        dashboard
            .body
            .contains(r#"<span class="badge" aria-label="3 unread">3</span>"#),
        "the header shows the unread count on every page"
    );
    assert!(
        dashboard
            .body
            .contains(r#"<span class="stat-value">3</span>"#)
    );
    assert!(
        dashboard
            .body
            .contains("Dip buy matched on ETH/USDT · 4 hours"),
        "the latest alerts are on the dashboard"
    );
    assert!(!dashboard.body.contains("Getting started"));
    let inbox = client.get("/notifications").await;
    assert!(inbox.body.contains("3 new alerts."));
    assert!(
        inbox
            .body
            .contains("Double top developing on BTC/USDT · 1 hour")
    );
    assert!(
        inbox
            .body
            .contains("Double top confirmed on BTC/USDT · 1 hour")
    );
    assert!(inbox.body.contains("Dip buy matched on ETH/USDT · 4 hours"));
    assert!(inbox.body.contains("Open monitor"));
    assert!(inbox.body.contains("Open custom pattern"));
    assert!(
        inbox
            .body
            .contains(r#"href="/markets/ethusdt?interval=4h">View ETH/USDT · 4 hours"#)
    );
    // Newest first.
    let custom = inbox.body.find("Dip buy matched").unwrap();
    let first = inbox.body.find("Double top developing").unwrap();
    assert!(custom < first);
    client.cleanup().await;
}

#[tokio::test]
async fn notifications_are_marked_read_one_by_one_or_all_at_once() {
    let mut client = new_client("read").await;
    client.register("trader@example.com").await;
    let db = client.db().clone();
    let p = make_custom(&db, 1, "Dip buy").await;
    for t in 1..=3 {
        custom_alert(&db, &p, t * 1_000).await;
    }
    let ids = notification_ids(&db, true).await;

    // One.
    let token = client.csrf("/notifications").await;
    let res = client
        .post(
            &format!("/notifications/{}/read", ids[0]),
            &format!("csrf_token={token}&show=new&page=1"),
        )
        .await;
    assert_eq!(
        res.location.as_deref(),
        Some("/notifications?show=new&msg=read")
    );
    assert_eq!(notification_ids(&db, true).await, ids[1..].to_vec());
    // Again: harmless.
    let again = client
        .post(
            &format!("/notifications/{}/read", ids[0]),
            &format!("csrf_token={token}&show=all"),
        )
        .await;
    assert_eq!(again.status, StatusCode::SEE_OTHER);
    let inbox = client.get("/notifications?show=new").await;
    assert!(inbox.body.contains("2 new alerts."));
    let all = client.get("/notifications?show=all").await;
    assert_eq!(all.body.matches("Dip buy matched").count(), 3);
    assert_eq!(
        all.body
            .matches(r#"<span class="pill warn">New</span>"#)
            .count(),
        2
    );

    // All, up to the newest one shown: a later arrival stays unread.
    let shown_newest = *ids.last().unwrap();
    custom_alert(&db, &p, 9_000).await;
    let res = client
        .post(
            "/notifications/read-all",
            &format!("csrf_token={token}&up_to={shown_newest}&show=new"),
        )
        .await;
    assert_eq!(
        res.location.as_deref(),
        Some("/notifications?show=new&msg=all-read")
    );
    let unread = notification_ids(&db, true).await;
    assert_eq!(unread.len(), 1);
    assert!(unread[0] > shown_newest);
    let page = client.get("/notifications?show=new&msg=all-read").await;
    assert!(page.body.contains("All alerts marked as read."));
    assert!(page.body.contains("1 new alert."));
    client.cleanup().await;
}

#[tokio::test]
async fn opening_a_notification_marks_it_read_and_opens_its_source() {
    let mut client = new_client("open").await;
    client.register("trader@example.com").await;
    let db = client.db().clone();
    let m = make_monitor(&db, 1).await;
    monitor::record_alert(&db, &m, &developing(1_000))
        .await
        .unwrap();
    let p = make_custom(&db, 1, "Dip buy").await;
    custom_alert(&db, &p, 5_000).await;
    let ids = notification_ids(&db, true).await;

    let token = client.csrf("/notifications").await;
    let res = client
        .post(
            &format!("/notifications/{}/open", ids[0]),
            &format!("csrf_token={token}"),
        )
        .await;
    assert_eq!(res.location, Some(format!("/monitors/{}", m.id)));
    let res = client
        .post(
            &format!("/notifications/{}/open", ids[1]),
            &format!("csrf_token={token}"),
        )
        .await;
    assert_eq!(res.location, Some(format!("/custom-patterns/{}", p.id)));
    assert!(notification_ids(&db, true).await.is_empty());
    client.cleanup().await;
}

#[tokio::test]
async fn the_inbox_pages_through_older_alerts() {
    let mut client = new_client("pages").await;
    client.register("trader@example.com").await;
    let db = client.db().clone();
    let p = make_custom(&db, 1, "Dip buy").await;
    for t in 1..=30 {
        custom_alert(&db, &p, t * 1_000).await;
    }
    let first = client.get("/notifications?show=all").await;
    assert_eq!(first.body.matches("Dip buy matched").count(), 25);
    assert!(
        first
            .body
            .contains(r#"href="/notifications?show=all&#38;page=2">Older"#)
    );
    let second = client.get("/notifications?show=all&page=2").await;
    assert_eq!(second.body.matches("Dip buy matched").count(), 5);
    assert!(second.body.contains("Page 2 · 30 alerts"));

    // Past the end: the last page instead.
    let past = client.get("/notifications?show=all&page=7").await;
    assert_eq!(
        past.location.as_deref(),
        Some("/notifications?show=all&page=2")
    );
    for bad in [
        "/notifications?page=0",
        "/notifications?page=abc",
        "/notifications?page=99999999999999999999",
        "/notifications?show=everything",
    ] {
        assert_eq!(client.get(bad).await.status, StatusCode::NOT_FOUND, "{bad}");
    }
    client.cleanup().await;
}

#[tokio::test]
async fn notifications_are_private() {
    let mut owner = new_client("private").await;
    owner.register("owner@example.com").await;
    let db = owner.db().clone();
    let p = make_custom(&db, 1, "Dip buy").await;
    custom_alert(&db, &p, 5_000).await;
    let id = notification_ids(&db, true).await[0];

    let mut other = owner.other_session();
    other.register("other@example.com").await;
    let inbox = other.get("/notifications?show=all").await;
    assert!(!inbox.body.contains("Dip buy"));
    assert!(!inbox.body.contains(r#"class="badge""#));
    let token = other.csrf("/notifications").await;
    for uri in [
        format!("/notifications/{id}/read"),
        format!("/notifications/{id}/open"),
    ] {
        let res = other.post(&uri, &format!("csrf_token={token}")).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND, "{uri}");
    }
    // "Mark all" only ever touches the caller's own notifications.
    other
        .post(
            "/notifications/read-all",
            &format!("csrf_token={token}&up_to={id}"),
        )
        .await;
    assert_eq!(notification_ids(&db, true).await, vec![id]);

    // Forms need a valid CSRF token.
    let res = owner
        .post(&format!("/notifications/{id}/read"), "csrf_token=forged")
        .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    owner.cleanup().await;
}

#[tokio::test]
async fn deleting_the_source_removes_its_notifications() {
    let mut client = new_client("cascade").await;
    client.register("trader@example.com").await;
    let db = client.db().clone();
    let m = make_monitor(&db, 1).await;
    monitor::record_alert(&db, &m, &developing(1_000))
        .await
        .unwrap();
    let p = make_custom(&db, 1, "Dip buy").await;
    custom_alert(&db, &p, 5_000).await;
    assert_eq!(notification_ids(&db, false).await.len(), 2);
    monitor::delete(&db, m.id, 1).await.unwrap();
    custom_pattern::delete(&db, p.id, 1).await.unwrap();
    assert!(notification_ids(&db, false).await.is_empty());
    client.cleanup().await;
}

#[tokio::test]
async fn notification_text_is_escaped() {
    let mut client = new_client("escape").await;
    client.register("trader@example.com").await;
    let db = client.db().clone();
    let p = make_custom(&db, 1, "<script>alert(1)</script>").await;
    custom_alert(&db, &p, 5_000).await;
    let inbox = client.get("/notifications").await;
    assert!(!inbox.body.contains("<script>alert(1)</script>"));
    assert!(inbox.body.contains("&#60;script&#62;alert(1)"));
    client.cleanup().await;
}

#[tokio::test]
async fn old_alerts_and_their_notifications_are_pruned() {
    let mut client = new_client("prune").await;
    client.register("trader@example.com").await;
    let db = client.db().clone();
    let m = make_monitor(&db, 1).await;
    monitor::record_alert(&db, &m, &developing(1_000))
        .await
        .unwrap();
    monitor::record_alert(&db, &m, &developing(500_000))
        .await
        .unwrap();
    let p = make_custom(&db, 1, "Dip buy").await;
    custom_alert(&db, &p, 5_000).await;
    custom_alert(&db, &p, 6_000).await;
    // The first alert of each kind is older than the retention period.
    for sql in [
        "UPDATE market_alerts SET detected_at = '2020-01-01T00:00:00Z' \
         WHERE id = (SELECT MIN(id) FROM market_alerts)",
        "UPDATE custom_pattern_alerts SET detected_at = '2020-01-01T00:00:00Z' \
         WHERE id = (SELECT MIN(id) FROM custom_pattern_alerts)",
    ] {
        sqlx::query(sql).execute(&db).await.unwrap();
    }
    sqlx::query("INSERT INTO ai_requests (user_id, kind, created_at) VALUES (1, 'question', 0)")
        .execute(&db)
        .await
        .unwrap();

    let report = monitoring::prune(&db).await.unwrap();
    assert_eq!(
        (
            report.market_alerts,
            report.custom_alerts,
            report.ai_requests
        ),
        (1, 1, 1)
    );
    assert_eq!(
        notification_ids(&db, false).await.len(),
        2,
        "recent ones stay"
    );
    let again = monitoring::prune(&db).await.unwrap();
    assert_eq!(again, monitoring::PruneReport::default());
    client.cleanup().await;
}
