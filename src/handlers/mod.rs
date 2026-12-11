//! Request handlers. Each handler turns an HTTP request into a response
//! and delegates real work to models and services.

pub mod auth;
pub mod candle_chart;
pub mod chart_markers;
pub mod charts;
pub mod custom_patterns;
pub mod dashboard;
pub mod health;
pub mod home;
pub mod markets;
pub mod monitors;
pub mod notifications;
pub mod patterns;

use crate::auth::CsrfToken;
use crate::models::user::User;

/// What the shared page header (`base.html`) shows. Every page template
/// has a `nav` field of this type.
pub struct Nav {
    /// Email of the signed-in user, if any.
    pub email: Option<String>,
    /// Token for the logout form in the header.
    pub csrf_token: String,
    /// Whether to show the log in / register / log out links. Error pages
    /// do not know who is signed in, so they hide them.
    pub account_links: bool,
    /// Unread notifications, shown next to the Alerts link.
    pub unread_alerts: i64,
}

impl Nav {
    pub fn new(user: Option<&User>, csrf: &CsrfToken) -> Self {
        Nav {
            email: user.map(|u| u.email.clone()),
            csrf_token: csrf.as_str().to_owned(),
            account_links: true,
            unread_alerts: user.map_or(0, |u| u.unread_alerts),
        }
    }

    pub fn hidden() -> Self {
        Nav {
            email: None,
            csrf_token: String::new(),
            account_links: false,
            unread_alerts: 0,
        }
    }
}

/// `2026-01-31T09:15:00Z` → `2026-01-31 09:15 UTC`.
pub fn pretty_time(iso: &str) -> String {
    match iso.split_once('T') {
        Some((date, time)) => format!("{date} {} UTC", time.get(..5).unwrap_or(time)),
        None => iso.to_owned(),
    }
}
