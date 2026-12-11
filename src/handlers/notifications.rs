//! The alert inbox: new (unread) notifications, previous ones, marking
//! them as read and opening what they are about.
//!
//! Every query is scoped to the signed-in user, so another user's
//! notification is "not found". Redirects go back to the inbox built from
//! validated values only, never to a URL taken from the request.

use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::response::{Html, IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::AppState;
use crate::auth::{CsrfToken, RequireUser};
use crate::error::AppError;
use crate::handlers::{Nav, pretty_time};
use crate::market::{market_href, market_label};
use crate::models::notification::{self, Filter, Notification};

/// Notifications per inbox page.
pub const PAGE_SIZE: i64 = 25;
/// The highest page number accepted, so the offset can never overflow.
const MAX_PAGE: i64 = 10_000;

/// Inbox position, from the query string or a form. Unknown values are
/// "not found" rather than silently replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct View {
    filter: Filter,
    page: i64,
}

impl View {
    fn parse(show: Option<&str>, page: Option<&str>) -> Result<View, AppError> {
        let filter = match show {
            None | Some("new") => Filter::Unread,
            Some("all") => Filter::All,
            Some(_) => return Err(AppError::NotFound),
        };
        let page = match page {
            None => 1,
            Some(raw) => raw
                .parse::<i64>()
                .ok()
                .filter(|p| (1..=MAX_PAGE).contains(p))
                .ok_or(AppError::NotFound)?,
        };
        Ok(View { filter, page })
    }

    fn show(self) -> &'static str {
        match self.filter {
            Filter::Unread => "new",
            Filter::All => "all",
        }
    }

    /// The inbox URL for this view, optionally with a page message.
    fn href(self, msg: Option<&str>) -> String {
        let mut href = format!("/notifications?show={}", self.show());
        if self.page > 1 {
            href.push_str(&format!("&page={}", self.page));
        }
        if let Some(msg) = msg {
            href.push_str(&format!("&msg={msg}"));
        }
        href
    }
}

struct ItemView {
    id: i64,
    title: String,
    body: String,
    created: String,
    read: bool,
    market: String,
    market_href: String,
    source_label: &'static str,
}

impl ItemView {
    fn new(n: &Notification) -> Self {
        ItemView {
            id: n.id,
            title: n.title.clone(),
            body: n.body.clone(),
            created: pretty_time(&n.created_at),
            read: n.is_read(),
            market: market_label(&n.symbol, &n.interval),
            market_href: market_href(&n.symbol, &n.interval),
            source_label: n.source_label(),
        }
    }
}

#[derive(Template)]
#[template(path = "notifications/list.html")]
struct ListTemplate {
    title: &'static str,
    nav: Nav,
    csrf_token: String,
    show: &'static str,
    page: i64,
    showing_new: bool,
    items: Vec<ItemView>,
    unread: i64,
    total: i64,
    /// Newest notification on this page, for "mark all as read".
    newest_id: Option<i64>,
    prev_href: Option<String>,
    next_href: Option<String>,
    message: Option<&'static str>,
}

#[derive(Deserialize)]
pub struct ListQuery {
    show: Option<String>,
    page: Option<String>,
    msg: Option<String>,
}

fn flash(msg: Option<&str>) -> Option<&'static str> {
    match msg? {
        "read" => Some("Marked as read."),
        "all-read" => Some("All alerts marked as read."),
        _ => None,
    }
}

/// `GET /notifications`: new alerts (default) or every alert, newest first.
pub async fn list(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Query(query): Query<ListQuery>,
) -> Result<Response, AppError> {
    let view = View::parse(query.show.as_deref(), query.page.as_deref())?;
    let total = notification::count_for_user(&state.db, user.id, view.filter).await?;
    let unread = match view.filter {
        Filter::Unread => total,
        Filter::All => notification::count_for_user(&state.db, user.id, Filter::Unread).await?,
    };
    let last_page = ((total + PAGE_SIZE - 1) / PAGE_SIZE).max(1);
    if view.page > last_page {
        // Marking the last unread items read empties later pages; go to the
        // last page that has items instead of showing an empty one.
        return Ok(Redirect::to(
            &View {
                page: last_page,
                ..view
            }
            .href(query.msg.as_deref().filter(|m| flash(Some(m)).is_some())),
        )
        .into_response());
    }
    let items = notification::list_for_user(
        &state.db,
        user.id,
        view.filter,
        PAGE_SIZE,
        (view.page - 1) * PAGE_SIZE,
    )
    .await?;
    let page_href = |page: i64| View { page, ..view }.href(None);
    let page = ListTemplate {
        title: "Alerts",
        nav: Nav::new(Some(&user), &csrf),
        csrf_token: csrf.as_str().to_owned(),
        show: view.show(),
        page: view.page,
        showing_new: view.filter == Filter::Unread,
        newest_id: items.first().map(|n| n.id),
        items: items.iter().map(ItemView::new).collect(),
        unread,
        total,
        prev_href: (view.page > 1).then(|| page_href(view.page - 1)),
        next_href: (view.page < last_page).then(|| page_href(view.page + 1)),
        message: flash(query.msg.as_deref()),
    };
    Ok(Html(page.render()?).into_response())
}

fn notification_id(raw: &str) -> Result<i64, AppError> {
    raw.parse::<i64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or(AppError::NotFound)
}

#[derive(Deserialize)]
pub struct ReadForm {
    csrf_token: String,
    show: Option<String>,
    page: Option<String>,
}

/// `POST /notifications/{id}/read`: marks one notification as read and
/// returns to the same inbox page.
pub async fn mark_read(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Path(id): Path<String>,
    Form(form): Form<ReadForm>,
) -> Result<Response, AppError> {
    csrf.verify(&form.csrf_token)?;
    let view = View::parse(form.show.as_deref(), form.page.as_deref())?;
    if !notification::mark_read(&state.db, notification_id(&id)?, user.id).await? {
        return Err(AppError::NotFound);
    }
    Ok(Redirect::to(&view.href(Some("read"))).into_response())
}

#[derive(Deserialize)]
pub struct OpenForm {
    csrf_token: String,
}

/// `POST /notifications/{id}/open`: marks a notification as read and opens
/// the monitor or custom pattern that raised it.
pub async fn open(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Path(id): Path<String>,
    Form(form): Form<OpenForm>,
) -> Result<Response, AppError> {
    csrf.verify(&form.csrf_token)?;
    let n = notification::find_for_user(&state.db, notification_id(&id)?, user.id)
        .await?
        .ok_or(AppError::NotFound)?;
    notification::mark_read(&state.db, n.id, user.id).await?;
    Ok(Redirect::to(&n.source_href()).into_response())
}

#[derive(Deserialize)]
pub struct ReadAllForm {
    csrf_token: String,
    /// The newest notification the user saw; later ones stay unread.
    up_to: String,
    show: Option<String>,
}

/// `POST /notifications/read-all`: marks every notification up to the
/// newest one shown as read.
pub async fn mark_all_read(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    csrf: CsrfToken,
    Form(form): Form<ReadAllForm>,
) -> Result<Response, AppError> {
    csrf.verify(&form.csrf_token)?;
    let view = View::parse(form.show.as_deref(), None)?;
    let up_to = notification_id(&form.up_to)?;
    let changed = notification::mark_all_read(&state.db, user.id, up_to).await?;
    tracing::info!(user_id = user.id, changed, "notifications marked read");
    Ok(Redirect::to(&view.href(Some("all-read"))).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_views_parse_strictly_and_link_back() {
        let default = View::parse(None, None).unwrap();
        assert_eq!(default.filter, Filter::Unread);
        assert_eq!(default.page, 1);
        assert_eq!(default.href(None), "/notifications?show=new");
        let all = View::parse(Some("all"), Some("3")).unwrap();
        assert_eq!(
            all.href(Some("read")),
            "/notifications?show=all&page=3&msg=read"
        );
        for (show, page) in [
            (Some("unread"), None),
            (None, Some("0")),
            (None, Some("-1")),
            (None, Some("10001")),
            (None, Some("9999999999999999999")),
            (None, Some("x")),
        ] {
            assert!(View::parse(show, page).is_err(), "{show:?} {page:?}");
        }
    }
}
