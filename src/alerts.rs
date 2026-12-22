//! Messages to Slack, Discord or a webhook. Every app sends through here.

use crate::auth::{Role, User};
use crate::error::{AppError, Result};
use crate::clock::time;
use crate::ui::{checkbox, error_text, field, heading, select, Page, PageResult, Visitor};
use crate::input::check_url;
use crate::{now_ms, App};
use axum::extract::State;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use maud::html;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

pub const MENU: (&str, &str, Role) = ("/alerts", "Alerts", Role::Admin);

/// Stored under the names used before alerts were shared, so saved settings keep working.
const ALERTS: &str = "uptime_alerts";
const LAST_DELIVERY: &str = "uptime_alert_delivery";
const ONLY: u64 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Json,
    Slack,
    Discord,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Json => "json",
            Format::Slack => "slack",
            Format::Discord => "discord",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub enabled: bool,
    pub format: Format,
    pub url: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { enabled: false, format: Format::Json, url: String::new() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Delivery {
    pub at: u64,
    pub ok: bool,
    pub message: String,
}

pub fn load(app: &App) -> Result<(Settings, Option<Delivery>)> {
    app.db.read(|r| Ok((r.get(ALERTS, ONLY)?.unwrap_or_default(), r.get(LAST_DELIVERY, ONLY)?)))
}

pub fn save(app: &App, mut settings: Settings) -> Result<()> {
    settings.url = settings.url.trim().to_owned();
    if settings.enabled || !settings.url.is_empty() {
        check_url(&settings.url)?;
    }
    app.db.write(|w| w.put(ALERTS, ONLY, &settings))
}

pub fn payload(format: Format, event: &str, text: &str) -> Value {
    match format {
        Format::Json => json!({ "event": event, "text": text, "at": now_ms() }),
        // Slack reads <…> as commands, such as calling everyone.
        Format::Slack => json!({ "text": text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;") }),
        // Monitor names must not be able to ping a whole Discord server.
        Format::Discord => json!({ "content": text, "allowed_mentions": { "parse": [] } }),
    }
}

/// Sends one message, trying three times, and remembers how it went.
async fn deliver(app: &App, settings: &Settings, event: &str, text: &str, pause: Duration) -> Result<Delivery> {
    let body = payload(settings.format, event, text);
    let mut message = String::new();
    let mut ok = false;
    for attempt in 0..3 {
        if attempt > 0 {
            tokio::time::sleep(pause * attempt).await;
        }
        let sent = app.http.post(&settings.url).timeout(Duration::from_secs(10)).json(&body).send().await;
        (ok, message) = match sent {
            Ok(r) => (r.status().is_success(), format!("HTTP {}", r.status().as_u16())),
            Err(e) if e.is_timeout() => (false, "No answer within 10 s".into()),
            Err(_) => (false, "Could not connect".into()),
        };
        if ok {
            break;
        }
    }
    let delivery = Delivery { at: now_ms(), ok, message };
    app.db.write(|w| w.put(LAST_DELIVERY, ONLY, &delivery))?;
    Ok(delivery)
}

/// Sends a message in the background if alerts are on. `event` lets automation tools tell messages apart.
pub fn send(app: &App, event: &'static str, text: String) {
    let app = app.clone();
    tokio::spawn(async move {
        let result = async {
            let (settings, _) = load(&app)?;
            if settings.enabled {
                deliver(&app, &settings, event, &text, Duration::from_secs(5)).await?;
            }
            Ok::<_, AppError>(())
        };
        if let Err(e) = result.await {
            eprintln!("alert failed: {}", e.message);
        }
    });
}

pub async fn send_test(app: &App) -> Result<Delivery> {
    let (settings, _) = load(app)?;
    if settings.url.is_empty() {
        return Err(AppError::invalid("Save a webhook address first"));
    }
    let text = format!("Test alert from {}", app.config.client.name);
    deliver(app, &settings, "test", &text, Duration::from_millis(500)).await
}

async fn get_alerts(State(app): State<App>, user: User) -> Result<Json<Value>> {
    user.need(Role::Admin)?;
    let (settings, last) = load(&app)?;
    Ok(Json(json!({ "settings": settings, "last_delivery": last })))
}

async fn save_alerts(State(app): State<App>, user: User, Json(body): Json<Settings>) -> Result<Json<Value>> {
    user.need(Role::Admin)?;
    save(&app, body)?;
    Ok(Json(json!({ "ok": true })))
}

async fn test_alert(State(app): State<App>, user: User) -> Result<Json<Delivery>> {
    user.need(Role::Admin)?;
    Ok(Json(send_test(&app).await?))
}

#[derive(Deserialize)]
struct AlertForm {
    enabled: Option<String>,
    format: Format,
    url: String,
}

fn alerts_view(app: &App, user: &User, form: &Settings, error: &str) -> PageResult {
    let (saved, last) = load(app)?;
    let formats = [("slack", "Slack"), ("discord", "Discord"), ("json", "Other (JSON webhook)")];
    let hint = "Slack, Discord or your automation tool gives you this. Treat it like a password.";
    Ok(Page { title: "Alerts", current: MENU.0, refresh_secs: None }.show(app, user, html! {
        (heading("Alerts", "Get a message when an app has news, like a site going down", html! {}))
        form method="post" class="card narrow" {
            (checkbox("Send alerts", "enabled", form.enabled))
            (select("Send to", "format", &formats, form.format.name()))
            (field("Webhook address", "url", &form.url).optional().hint(hint))
            (error_text(error))
            button class="btn primary" { "Save" }
        }
        div class="card narrow" {
            h2 { "Test" }
            p class="muted" { @match last {
                Some(d) => {
                    "Last message: " (if d.ok { "delivered" } else { "failed" }) " (" (d.message) "), " (time(&app.config, d.at))
                }
                None => { "No message sent yet." }
            } }
            br;
            form method="post" action="/alerts/test" { button class="btn" disabled[saved.url.is_empty()] { "Send a test alert" } }
        }
    }))
}

async fn alerts_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    user.need(Role::Admin)?;
    alerts_view(&app, &user, &load(&app)?.0, "")
}

async fn alerts_send(State(app): State<App>, Visitor(user): Visitor, Form(form): Form<AlertForm>) -> PageResult<Response> {
    user.need(Role::Admin)?;
    let settings = Settings { enabled: form.enabled.is_some(), format: form.format, url: form.url };
    Ok(match save(&app, settings.clone()) {
        Ok(()) => Redirect::to("/alerts").into_response(),
        Err(e) => (e.status, alerts_view(&app, &user, &settings, &e.message)?).into_response(),
    })
}

async fn alerts_test_send(State(app): State<App>, Visitor(user): Visitor) -> PageResult<Redirect> {
    let _ = test_alert(State(app), user).await?;
    Ok(Redirect::to("/alerts"))
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/alerts", get(get_alerts).put(save_alerts))
        .route("/api/alerts/test", post(test_alert))
        .route("/alerts", get(alerts_page).post(alerts_send))
        .route("/alerts/test", post(alerts_test_send))
}
