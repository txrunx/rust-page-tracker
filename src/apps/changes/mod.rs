//! Change tracker: reads web pages on a schedule, keeps versions and shows what changed.

mod diff;
mod pages;
mod read;
#[cfg(test)]
mod tests;

pub use pages::MENU;

use crate::auth::{Role, User};
use crate::config::Config;
use crate::db::{require, Reader, Writer};
use crate::error::{AppError, Result};
use crate::input::check_url;
use crate::jobs::{Claim, Jobs};
use crate::public_web::public_client;
use crate::web::open_client;
use crate::{alerts, now_ms, App};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use diff::{compare, Diff};
use redb::{ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const WATCHES: &str = "changes_watches";
const STATES: &str = "changes_states";
/// (watch, time) -> lines added and removed. The first version of a page has neither.
const VERSIONS: TableDefinition<(u64, u64), Option<(u32, u32)>> = TableDefinition::new("changes_versions");
/// (watch, time) -> the text. Kept apart so listing versions doesn't read every text.
const TEXTS: TableDefinition<(u64, u64), &str> = TableDefinition::new("changes_texts");

const RETRY_MINUTES: u64 = 15;
/// A page that can't be read this many times in a row is worth a message.
const FAILURES_TO_ALERT: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Watch {
    pub id: u64,
    /// Goes up on every edit, so a check started before the edit is ignored.
    revision: u64,
    pub created: u64,
    #[serde(flatten)]
    pub settings: WatchSettings,
}

impl std::ops::Deref for Watch {
    type Target = WatchSettings;
    fn deref(&self) -> &WatchSettings {
        &self.settings
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchSettings {
    pub name: String,
    pub url: String,
    pub every_minutes: u64,
    /// CSS selector. Only this part of the page is compared.
    pub part: Option<String>,
    /// Lines containing any of these texts are left out, one per line.
    #[serde(default)]
    pub ignore: String,
    /// Send an alert only when a new line contains this.
    pub alert_text: Option<String>,
    pub active: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WatchState {
    /// Time of the version the page is compared with. None until the first good read.
    current: Option<u64>,
    last_check: Option<u64>,
    last_change: Option<u64>,
    error: Option<String>,
    failures: u32,
}

#[derive(Serialize)]
struct Item {
    #[serde(flatten)]
    watch: Watch,
    state: WatchState,
}

#[derive(Serialize)]
struct Version {
    at: u64,
    /// None for the first version, which has nothing to be compared with.
    lines: Option<(u32, u32)>,
}

pub struct Engine {
    http: reqwest::Client,
    jobs: Arc<Jobs>,
}

impl Engine {
    pub fn new(config: &Config) -> std::result::Result<Self, String> {
        let http = if config.changes.allow_private_addresses { open_client() } else { public_client() }?;
        Ok(Self { http, jobs: Jobs::new(8) })
    }
}

pub fn create_tables(w: &Writer) -> Result<()> {
    w.0.open_table(VERSIONS)?;
    w.0.open_table(TEXTS)?;
    Ok(())
}

impl WatchSettings {
    fn cleaned(mut self) -> Result<Self> {
        let tidy = |text: Option<String>| text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
        self.name = self.name.trim().to_owned();
        self.url = self.url.trim().to_owned();
        self.part = tidy(self.part);
        self.alert_text = tidy(self.alert_text);
        self.ignore = self.ignore.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n");
        if self.name.is_empty() || self.name.chars().count() > 100 {
            return Err(AppError::invalid("Name must be 1 to 100 characters"));
        }
        check_url(&self.url)?;
        if !(1..=10_080).contains(&self.every_minutes) {
            return Err(AppError::invalid("Check interval must be 1 minute to 1 week"));
        }
        if let Some(part) = &self.part {
            if part.len() > 300 {
                return Err(AppError::invalid("Page part must be at most 300 characters"));
            }
            read::parse_part(part).map_err(AppError::invalid)?;
        }
        if self.alert_text.as_ref().is_some_and(|t| t.chars().count() > 200) || self.ignore.len() > 2000 {
            return Err(AppError::invalid("The alert text or the ignored texts are too long"));
        }
        Ok(self)
    }

    /// Whether the text would now differ even if the page did not.
    fn reads_differently(&self, old: &Self) -> bool {
        (&self.url, &self.part, &self.ignore) != (&old.url, &old.part, &old.ignore)
    }
}

fn is_due(watch: &Watch, state: &WatchState, now: u64) -> bool {
    let minutes = if state.failures > 0 { watch.every_minutes.min(RETRY_MINUTES) } else { watch.every_minutes };
    watch.active && state.last_check.is_none_or(|last| now.saturating_sub(last) >= minutes * 60_000)
}

/// Saves what was read. Returns the message to send, if there is one.
fn record(w: &Writer, checked: &Watch, read: std::result::Result<String, String>, keep: usize) -> Result<Option<(&'static str, String)>> {
    let id = checked.id;
    match w.get::<Watch>(WATCHES, id)? {
        Some(current) if current.revision == checked.revision => {}
        _ => return Ok(None),
    }
    let mut state: WatchState = w.get(STATES, id)?.unwrap_or_default();
    // Never earlier than the last version, even if the clock was set back.
    let now = now_ms().max(state.current.map_or(0, |at| at + 1));
    state.last_check = Some(now);
    let mut message = None;
    match read {
        Err(error) => {
            state.failures = state.failures.saturating_add(1);
            if state.failures == FAILURES_TO_ALERT {
                message = Some(("problem", format!("CAN'T READ: {} ({}). {error}", checked.name, checked.url)));
            }
            state.error = Some(error);
        }
        Ok(text) => {
            (state.failures, state.error) = (0, None);
            let old = match state.current {
                Some(at) => w.0.open_table(TEXTS)?.get((id, at))?.map(|t| t.value().to_owned()),
                None => None,
            };
            if old.as_deref() != Some(text.as_str()) {
                let diff = old.map(|old| compare(&old, &text));
                if let Some(diff) = &diff {
                    state.last_change = Some(now);
                    message = change_message(checked, diff);
                }
                w.0.open_table(VERSIONS)?.insert((id, now), diff.map(|d| (d.added, d.removed)))?;
                w.0.open_table(TEXTS)?.insert((id, now), text.as_str())?;
                state.current = Some(now);
                remove_old_versions(w, id, keep)?;
            }
        }
    }
    w.put(STATES, id, &state)?;
    Ok(message)
}

fn change_message(watch: &Watch, diff: &Diff) -> Option<(&'static str, String)> {
    let wanted = watch.alert_text.as_ref().map(|t| t.to_lowercase());
    let found = diff.added_lines().find(|line| wanted.as_ref().is_none_or(|t| line.to_lowercase().contains(t)));
    if wanted.is_some() && found.is_none() {
        return None;
    }
    let mut text = format!("CHANGED: {} ({}). {}", watch.name, watch.url, counts(diff.added, diff.removed));
    if let Some(line) = found {
        let short: String = line.chars().take(150).collect();
        text += &format!(". New: {short}");
    }
    Some(("changed", text))
}

fn counts(added: u32, removed: u32) -> String {
    let lines = |n: u32| if n == 1 { "1 line".to_owned() } else { format!("{n} lines") };
    format!("{} added, {} removed", lines(added), lines(removed))
}

fn remove_old_versions(w: &Writer, id: u64, keep: usize) -> Result<()> {
    let mut versions = w.0.open_table(VERSIONS)?;
    let oldest = versions.range((id, 0)..=(id, u64::MAX))?.rev().nth(keep - 1).transpose()?.map(|row| row.0.value().1);
    if let Some(oldest) = oldest {
        versions.retain_in((id, 0)..(id, oldest), |_, _| false)?;
        w.0.open_table(TEXTS)?.retain_in((id, 0)..(id, oldest), |_, _| false)?;
    }
    Ok(())
}

fn forget_versions(w: &Writer, id: u64) -> Result<()> {
    w.0.open_table(VERSIONS)?.retain_in((id, 0)..=(id, u64::MAX), |_, _| false)?;
    w.0.open_table(TEXTS)?.retain_in((id, 0)..=(id, u64::MAX), |_, _| false)?;
    Ok(())
}

async fn check_now(app: App, claim: Claim, watch: Watch) -> Result<()> {
    let _turn = claim.turn().await?;
    let options = &app.config.changes;
    let read = read::read(&app.apps.changes.http, &watch, options.allow_private_addresses).await;
    let message = app.db.write(|w| record(w, &watch, read, options.keep_versions))?;
    if let Some((event, text)) = message {
        alerts::send(&app, event, text);
    }
    Ok(())
}

fn load_items(r: &Reader) -> Result<Vec<Item>> {
    r.list::<Watch>(WATCHES)?
        .into_iter()
        .map(|watch| Ok(Item { state: r.get(STATES, watch.id)?.unwrap_or_default(), watch }))
        .collect()
}

fn load_item(r: &Reader, id: u64) -> Result<Item> {
    let watch: Watch = require(r.get(WATCHES, id)?, "Page")?;
    Ok(Item { watch, state: r.get(STATES, id)?.unwrap_or_default() })
}

/// Newest first.
fn load_versions(r: &Reader, id: u64) -> Result<Vec<Version>> {
    let table = r.0.open_table(VERSIONS)?;
    let rows = table.range((id, 0)..=(id, u64::MAX))?.rev();
    rows.map(|row| row.map(|(key, lines)| Version { at: key.value().1, lines: lines.value() }).map_err(Into::into)).collect()
}

/// A version's text and the text of the one before it, if that is still kept.
fn load_texts(r: &Reader, id: u64, at: u64) -> Result<(String, Option<String>)> {
    let texts = r.0.open_table(TEXTS)?;
    let text = require(texts.get((id, at))?, "Version")?.value().to_owned();
    let before = texts.range((id, 0)..(id, at))?.next_back().transpose()?.map(|row| row.1.value().to_owned());
    Ok((text, before))
}

pub async fn run_scheduler(app: App) {
    let mut ticks = tokio::time::interval(Duration::from_secs(2));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let Ok(items) = app.db.read(load_items) else { continue }; // already logged
        let now = now_ms();
        for Item { watch, state } in items {
            if !is_due(&watch, &state, now) {
                continue;
            }
            if let Some(claim) = app.apps.changes.jobs.claim(watch.id) {
                tokio::spawn(check_now(app.clone(), claim, watch));
            }
        }
    }
}

async fn list(State(app): State<App>, _user: User) -> Result<Json<Vec<Item>>> {
    app.db.read(load_items).map(Json)
}

async fn create(State(app): State<App>, user: User, Json(body): Json<WatchSettings>) -> Result<Json<Watch>> {
    user.need(Role::Editor)?;
    let settings = body.cleaned()?;
    app.db.write(|w| {
        let watch = Watch { id: w.next_id(WATCHES)?, revision: 1, created: now_ms(), settings };
        w.put(WATCHES, watch.id, &watch)?;
        Ok(Json(watch))
    })
}

async fn update(
    State(app): State<App>, user: User, Path(id): Path<u64>, Json(body): Json<WatchSettings>,
) -> Result<Json<Watch>> {
    user.need(Role::Editor)?;
    let settings = body.cleaned()?;
    app.db.write(|w| {
        let mut watch: Watch = require(w.get(WATCHES, id)?, "Page")?;
        if settings.reads_differently(&watch.settings) {
            forget_versions(w, id)?;
            w.put(STATES, id, &WatchState::default())?;
        }
        watch.settings = settings;
        watch.revision += 1;
        w.put(WATCHES, id, &watch)?;
        Ok(Json(watch))
    })
}

async fn remove(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    user.need(Role::Editor)?;
    app.db.write(|w| {
        if !w.delete(WATCHES, id)? {
            return Err(AppError::not_found("Page"));
        }
        w.delete(STATES, id)?;
        forget_versions(w, id)?;
        Ok(Json(json!({ "ok": true })))
    })
}

async fn check(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Item>> {
    user.need(Role::Editor)?;
    let watch = app.db.read(|r| load_item(r, id))?.watch;
    if !watch.active {
        return Err(AppError::invalid("This page is paused"));
    }
    let claim = app.apps.changes.jobs.claim(id)
        .ok_or_else(|| AppError::new(StatusCode::CONFLICT, "A check is already running"))?;
    check_now(app.clone(), claim, watch).await?;
    app.db.read(|r| load_item(r, id)).map(Json)
}

async fn versions(State(app): State<App>, _user: User, Path(id): Path<u64>) -> Result<Json<Vec<Version>>> {
    app.db.read(|r| {
        load_item(r, id)?;
        load_versions(r, id).map(Json)
    })
}

async fn version(State(app): State<App>, _user: User, Path((id, at)): Path<(u64, u64)>) -> Result<Json<Value>> {
    let (text, before) = app.db.read(|r| load_texts(r, id, at))?;
    Ok(Json(json!({ "at": at, "text": text, "previous_text": before })))
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/changes", get(list).post(create))
        .route("/api/changes/{id}", put(update).delete(remove))
        .route("/api/changes/{id}/check", post(check))
        .route("/api/changes/{id}/versions", get(versions))
        .route("/api/changes/{id}/versions/{at}", get(version))
        .merge(pages::routes())
}
