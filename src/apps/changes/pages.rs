//! Change tracker pages. They call the same functions as the JSON API.

use super::*;
use crate::clock::{duration, time};
use crate::ui::{badge, confirm, error_text, field, heading, select, stat, textarea, Page, PageResult, Visitor};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use maud::{html, Markup};

pub const MENU: [(&str, &str, Role); 1] = [("/changes", "Page changes", Role::Viewer)];
const INTERVALS: [(&str, &str); 7] = [
    ("5", "5 minutes"), ("15", "15 minutes"), ("60", "hour"), ("360", "6 hours"),
    ("720", "12 hours"), ("1440", "day"), ("10080", "week"),
];
/// More lines than this are left out of a page, not out of the saved version.
const MAX_LINES: usize = 2000;

fn page(title: &str, refresh_secs: Option<u32>) -> Page<'_> {
    Page { title, current: "/changes", refresh_secs }
}

fn status(item: &Item) -> Markup {
    match &item.state {
        _ if !item.watch.active => badge("", "Ⅱ", "Paused"),
        s if s.error.is_some() => badge("retry", "!", "Can't read"),
        s if s.current.is_none() => badge("", "…", "Waiting"),
        _ => badge("up", "✓", "Watching"),
    }
}

fn ago(at: Option<u64>) -> String {
    at.map_or_else(|| "–".into(), |at| format!("{} ago", duration(now_ms().saturating_sub(at))))
}

async fn list_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    let Json(items) = list(State(app.clone()), user.clone()).await?;
    let add = html! { @if user.role >= Role::Editor { a class="btn primary" href="/changes/new" { "Track a page" } } };
    Ok(page("Page changes", Some(15)).show(&app, &user, html! {
        (heading("Page changes", "Web pages being compared with their last version", add))
        @if items.is_empty() {
            div class="card empty" {
                h2 { "No pages are tracked yet" }
                p class="muted" { "Add a price page, a job board or a competitor's news, and you'll see what changes." }
            }
        } @else { div class="card scroll" { table {
            thead { tr { th { "Status" } th { "Page" } th { "Last change" } th { "Last check" } } }
            tbody { @for item in &items { tr {
                td { (status(item)) }
                td {
                    a href={ "/changes/" (item.watch.id) } { (item.watch.name) }
                    div class="muted small target" title=(item.watch.url) { (item.watch.url) }
                }
                td { @if item.state.last_change.is_some() { (ago(item.state.last_change)) } @else { span class="muted" { "None yet" } } }
                td { (ago(item.state.last_check)) }
            } } }
        } } }
    }))
}

fn diff_view(old: &str, new: &str) -> Markup {
    let diff = compare(old, new);
    let mut left = MAX_LINES;
    html! { div class="diff" {
        @for (i, group) in diff.groups.iter().enumerate() {
            @if i > 0 && left > 0 { div class="gap" { "⋯" } }
            @for (kind, text) in group.iter().take(left) {
                @match kind {
                    diff::Kind::Same => { div { span aria-hidden="true" { " " } (text) } }
                    diff::Kind::Added => { ins { span aria-label="added" { "+" } (text) } }
                    diff::Kind::Removed => { del { span aria-label="removed" { "−" } (text) } }
                }
            }
            @let _ = left = left.saturating_sub(group.len());
        }
        @if left == 0 { div class="gap" { "The rest is too long to show here." } }
    } }
}

fn text_view(text: &str) -> Markup {
    html! { div class="diff" {
        @for line in text.lines().take(MAX_LINES) { div { (line) } }
        @if text.lines().nth(MAX_LINES).is_some() { div class="gap" { "The rest is too long to show here." } }
    } }
}

async fn watch_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    let (item, versions, texts) = app.db.read(|r| {
        let item = load_item(r, id)?;
        let texts = item.state.current.map(|at| load_texts(r, id, at)).transpose()?;
        Ok((item, load_versions(r, id)?, texts))
    })?;
    let link = format!("/changes/{id}");
    let watch = &item.watch;
    let actions = html! { @if user.role >= Role::Editor { div class="row" {
        @if watch.active { form method="post" action={ (link) "/check" } { button class="btn" { "Check now" } } }
        form method="post" action={ (link) "/pause" } { button class="btn" { @if watch.active { "Pause" } @else { "Resume" } } }
        a class="btn" href={ (link) "/edit" } { "Edit" }
        a class="btn danger" href={ (link) "/delete" } { "Delete" }
    } } };
    let waiting = watch.active && item.state.last_check.is_none();
    Ok(page(&watch.name, Some(if waiting { 3 } else { 60 })).show(&app, &user, html! {
        (heading(&watch.name, "", actions))
        p class="lead" { a href=(watch.url) rel="noreferrer" { (watch.url) } }
        div class="stats" {
            div class="card" { p class="muted small" { "Now" } p class="stat" { (status(&item)) } p class="muted small" { (item.state.error.as_deref().unwrap_or("")) } }
            (stat("Last change", &item.state.last_change.map_or_else(|| "None yet".into(), |at| ago(Some(at)))))
            (stat("Last check", &ago(item.state.last_check)))
        }
        @if let Some((text, before)) = &texts {
            @if let Some(before) = before {
                div class="card" { h2 { "Latest change" } (diff_view(before, text)) }
            }
            div class="card" { details open[before.is_none()] { summary { "Text being compared" } (text_view(text)) } }
        } @else {
            div class="card" { p class="muted" { "The first version is saved after the first successful check. Changes are found from then on." } }
        }
        @if versions.len() > 1 { div class="card" {
            h2 { "Versions" }
            table {
                thead { tr { th { "Saved" } th { "What changed" } } }
                tbody { @for v in &versions { tr {
                    td { a href={ (link) "/versions/" (v.at) } { (time(&app.config, v.at)) } }
                    td { @match v.lines { Some((added, removed)) => (counts(added, removed)), None => "First version" } }
                } } }
            }
        } }
    }))
}

async fn version_page(State(app): State<App>, Visitor(user): Visitor, Path((id, at)): Path<(u64, u64)>) -> PageResult {
    let (item, (text, before)) = app.db.read(|r| Ok((load_item(r, id)?, load_texts(r, id, at)?)))?;
    let back = html! { a class="btn" href={ "/changes/" (id) } { "Back" } };
    Ok(page(&item.watch.name, None).show(&app, &user, html! {
        (heading(&item.watch.name, &format!("Version from {}", time(&app.config, at)), back))
        @if let Some(before) = &before { div class="card" { h2 { "What changed" } (diff_view(before, &text)) } }
        div class="card" { h2 { "Full text" } (text_view(&text)) }
    }))
}

/// Everything as typed, so a rejected form can be shown again unchanged.
#[derive(Deserialize)]
struct WatchForm {
    name: String,
    url: String,
    every_minutes: u64,
    part: String,
    ignore: String,
    alert_text: String,
}

impl WatchForm {
    fn filled(s: &WatchSettings) -> Self {
        Self {
            name: s.name.clone(), url: s.url.clone(), every_minutes: s.every_minutes,
            part: s.part.clone().unwrap_or_default(), ignore: s.ignore.clone(), alert_text: s.alert_text.clone().unwrap_or_default(),
        }
    }

    fn settings(&self, active: bool) -> WatchSettings {
        WatchSettings {
            name: self.name.clone(), url: self.url.clone(), every_minutes: self.every_minutes,
            part: Some(self.part.clone()), ignore: self.ignore.clone(), alert_text: Some(self.alert_text.clone()), active,
        }
    }
}

fn watch_form(app: &App, user: &User, form: &WatchForm, id: Option<u64>, error: &str) -> Markup {
    let title = if id.is_some() { "Edit page" } else { "Track a page" };
    let back = id.map_or_else(|| "/changes".into(), |id| format!("/changes/{id}"));
    let every = form.every_minutes.to_string();
    // An interval set through the API may not be in the list.
    let own = format!("{every} minutes");
    let mut intervals = INTERVALS.to_vec();
    if !intervals.iter().any(|(value, _)| *value == every) {
        intervals.push((&every, &own));
    }
    page(title, None).show(app, user, html! {
        (heading(title, "", html! {}))
        form method="post" class="card narrow" {
            (field("Name", "name", &form.name))
            (field("Address", "url", &form.url).hint("The full address, starting with https://"))
            (select("Check every", "every_minutes", &intervals, &every))
            (field("Only this part of the page", "part", &form.part).optional()
                .hint("Optional CSS selector, like #price or .news. Leave empty for the whole page."))
            (textarea("Ignore lines containing", "ignore", &form.ignore, "Optional, one per line. Good for dates, counters and ads."))
            (field("Alert only when new text contains", "alert_text", &form.alert_text).optional()
                .hint("Optional, like \"in stock\". Every change is still saved."))
            @if id.is_some() { p class="muted small" { "Changing the address, part or ignored lines starts over and deletes saved versions." } br; }
            (error_text(error))
            div class="row" { button class="btn primary" { "Save" } a class="btn" href=(back) { "Cancel" } }
        }
    })
}

async fn new_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    user.need(Role::Editor)?;
    let empty = WatchForm {
        name: String::new(), url: String::new(), every_minutes: 60, part: String::new(), ignore: String::new(), alert_text: String::new(),
    };
    Ok(watch_form(&app, &user, &empty, None, ""))
}

async fn new_send(State(app): State<App>, Visitor(user): Visitor, Form(form): Form<WatchForm>) -> PageResult<Response> {
    user.need(Role::Editor)?;
    Ok(match create(State(app.clone()), user.clone(), Json(form.settings(true))).await {
        Ok(Json(watch)) => Redirect::to(&format!("/changes/{}", watch.id)).into_response(),
        Err(e) => (e.status, watch_form(&app, &user, &form, None, &e.message)).into_response(),
    })
}

fn find(app: &App, id: u64) -> Result<Watch> {
    Ok(app.db.read(|r| load_item(r, id))?.watch)
}

async fn edit_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Editor)?;
    let form = WatchForm::filled(&find(&app, id)?.settings);
    Ok(watch_form(&app, &user, &form, Some(id), ""))
}

async fn edit_send(
    State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(form): Form<WatchForm>,
) -> PageResult<Response> {
    user.need(Role::Editor)?;
    let settings = form.settings(find(&app, id)?.active);
    Ok(match update(State(app.clone()), user.clone(), Path(id), Json(settings)).await {
        Ok(_) => Redirect::to(&format!("/changes/{id}")).into_response(),
        Err(e) => (e.status, watch_form(&app, &user, &form, Some(id), &e.message)).into_response(),
    })
}

async fn pause_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    let mut settings = find(&app, id)?.settings;
    settings.active = !settings.active;
    let _ = update(State(app), user, Path(id), Json(settings)).await?;
    Ok(Redirect::to(&format!("/changes/{id}")))
}

async fn check_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    match check(State(app), user, Path(id)).await {
        // Already being checked: the page will show that result.
        Err(e) if e.status != StatusCode::CONFLICT => Err(e.into()),
        _ => Ok(Redirect::to(&format!("/changes/{id}"))),
    }
}

async fn delete_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Editor)?;
    let title = format!("Stop tracking {}?", find(&app, id)?.name);
    let text = "Its saved versions will be deleted too. This can't be undone.";
    Ok(page("Delete page", None).show(&app, &user, confirm(&title, text, "Delete", &format!("/changes/{id}"))))
}

async fn delete_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    let _ = remove(State(app), user, Path(id)).await?;
    Ok(Redirect::to("/changes"))
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/changes", get(list_page))
        .route("/changes/new", get(new_page).post(new_send))
        .route("/changes/{id}", get(watch_page))
        .route("/changes/{id}/versions/{at}", get(version_page))
        .route("/changes/{id}/edit", get(edit_page).post(edit_send))
        .route("/changes/{id}/delete", get(delete_page).post(delete_send))
        .route("/changes/{id}/pause", post(pause_send))
        .route("/changes/{id}/check", post(check_send))
}
