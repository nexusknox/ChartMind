//! The signed-in user's dashboard: new alerts first, what they have set
//! up, and a way into every tool.

use askama::Template;
use axum::extract::State;
use axum::response::Html;

use crate::AppState;
use crate::auth::{CsrfToken, RequireUser};
use crate::error::AppError;
use crate::handlers::{Nav, pretty_time};
use crate::market::{market_href, market_label};
use crate::models::notification::{self, Filter};
use crate::models::user::{self, Activity};

/// Latest alerts shown on the dashboard.
const LATEST_ALERTS: i64 = 5;

/// One entry in the tools grid.
struct Tool {
    name: &'static str,
    description: &'static str,
    href: &'static str,
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "Chart analysis",
        description: "Upload a chart screenshot and get an explanation of its structure and patterns.",
        href: "/charts/new",
    },
    Tool {
        name: "Previous uploads",
        description: "Revisit charts you have uploaded, their analyses and chart conversations.",
        href: "/charts",
    },
    Tool {
        name: "Pattern scanner",
        description: "Find double tops, triangles, flags and more in OHLC candle data using explicit, rule-based detection.",
        href: "/patterns",
    },
    Tool {
        name: "Live markets",
        description: "Current prices and candles for BTC, ETH and SOL from Binance, updated live.",
        href: "/markets",
    },
    Tool {
        name: "Market monitoring",
        description: "Watch BTC, ETH and SOL markets for chosen patterns and see when they were detected.",
        href: "/monitors",
    },
    Tool {
        name: "Custom patterns",
        description: "Combine conditions such as swing-high breaks, engulfing candles and moving average retests, and get an alert when they happen.",
        href: "/custom-patterns",
    },
    Tool {
        name: "Alerts",
        description: "New and previous alerts from your monitors and custom patterns.",
        href: "/notifications",
    },
];

struct LatestAlert {
    title: String,
    created: String,
    read: bool,
    market: String,
    market_href: String,
}

#[derive(Template)]
#[template(path = "dashboard.html")]
struct DashboardTemplate {
    title: &'static str,
    nav: Nav,
    email: String,
    unread: i64,
    activity: Activity,
    latest: Vec<LatestAlert>,
    /// Nothing set up yet: show the getting-started steps.
    new_user: bool,
    tools: &'static [Tool],
}

/// Only reachable when signed in: `RequireUser` redirects everyone else to
/// the login page before this function runs.
pub async fn index(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
) -> Result<Html<String>, AppError> {
    let activity = user::activity(&state.db, user.id).await?;
    let latest =
        notification::list_for_user(&state.db, user.id, Filter::All, LATEST_ALERTS, 0).await?;
    let page = DashboardTemplate {
        title: "Dashboard",
        nav: Nav::new(Some(&user), &csrf),
        unread: user.unread_alerts,
        new_user: activity == Activity::default() && latest.is_empty(),
        activity,
        latest: latest
            .iter()
            .map(|n| LatestAlert {
                title: n.title.clone(),
                created: pretty_time(&n.created_at),
                read: n.is_read(),
                market: market_label(&n.symbol, &n.interval),
                market_href: market_href(&n.symbol, &n.interval),
            })
            .collect(),
        email: user.email,
        tools: TOOLS,
    };
    Ok(Html(page.render()?))
}
