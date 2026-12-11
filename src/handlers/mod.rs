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

use serde::Deserialize;

use crate::auth::CsrfToken;
use crate::error::AppError;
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

/// A positive database id from a URL path or form field. Anything else is
/// "not found", like an id that does not exist.
pub fn parse_id(raw: &str) -> Result<i64, AppError> {
    raw.parse::<i64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or(AppError::NotFound)
}

/// A form with repeated fields (`pattern=a&pattern=b`), read as pairs.
pub type Fields = Vec<(String, String)>;

/// The first value of a form field, or `""`.
pub fn field<'a>(fields: &'a Fields, name: &str) -> &'a str {
    fields
        .iter()
        .find(|(k, _)| k == name)
        .map_or("", |(_, v)| v.as_str())
}

/// `?msg=` after a redirect, naming a message the page shows.
#[derive(Deserialize)]
pub struct MessageQuery {
    pub msg: Option<String>,
}

/// Pause or resume form. It sends the state to switch to (rather than
/// "flip"), so a repeated submission is harmless.
#[derive(Deserialize)]
pub struct ToggleForm {
    pub csrf_token: String,
    pub active: String,
}

impl ToggleForm {
    /// The requested state; anything but `true` or `false` is "not found".
    pub fn target(&self) -> Result<bool, AppError> {
        match self.active.as_str() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err(AppError::NotFound),
        }
    }
}

/// A form that carries only its CSRF token, such as a delete button.
#[derive(Deserialize)]
pub struct TokenForm {
    pub csrf_token: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_must_be_positive_numbers() {
        assert_eq!(parse_id("42").unwrap(), 42);
        for bad in ["0", "-3", "abc", "", "1.5", "99999999999999999999"] {
            assert!(parse_id(bad).is_err(), "{bad}");
        }
    }
}
