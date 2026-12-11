//! The signed-in user's dashboard.

use askama::Template;
use axum::response::Html;

use crate::auth::{CsrfToken, RequireUser};
use crate::error::AppError;
use crate::handlers::Nav;

/// One entry on the dashboard. Tools built in later stages have no link
/// yet; their cards say so instead of linking to a dead page.
struct Tool {
    name: &'static str,
    description: &'static str,
    href: Option<&'static str>,
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "Chart analysis",
        description: "Upload a chart screenshot and get an explanation of its structure and patterns.",
        href: Some("/charts/new"),
    },
    Tool {
        name: "Previous uploads",
        description: "Revisit charts you have uploaded and their analyses.",
        href: Some("/charts"),
    },
    Tool {
        name: "Chart conversations",
        description: "Ask follow-up questions about any of your charts.",
        href: Some("/charts"),
    },
    Tool {
        name: "Pattern scanner",
        description: "Find double tops, triangles, flags and more in OHLC candle data using explicit, rule-based detection.",
        href: Some("/patterns"),
    },
    Tool {
        name: "Live markets",
        description: "Current prices and candles for BTC, ETH and SOL from Binance, updated live.",
        href: Some("/markets"),
    },
    Tool {
        name: "Market monitoring",
        description: "Watch BTC, ETH and SOL markets for chosen patterns and see when they were detected.",
        href: Some("/monitors"),
    },
    Tool {
        name: "Custom patterns",
        description: "Combine conditions such as swing-high breaks, engulfing candles and moving average retests, and get an alert when they happen.",
        href: Some("/custom-patterns"),
    },
    Tool {
        name: "Alerts",
        description: "See when a monitored pattern or condition occurs.",
        href: None,
    },
];

#[derive(Template)]
#[template(path = "dashboard.html")]
struct DashboardTemplate {
    title: &'static str,
    nav: Nav,
    email: String,
    tools: &'static [Tool],
}

/// Only reachable when signed in: `RequireUser` redirects everyone else to
/// the login page before this function runs.
pub async fn index(
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
) -> Result<Html<String>, AppError> {
    let page = DashboardTemplate {
        title: "Dashboard",
        nav: Nav::new(Some(&user), &csrf),
        email: user.email,
        tools: TOOLS,
    };
    Ok(Html(page.render()?))
}
