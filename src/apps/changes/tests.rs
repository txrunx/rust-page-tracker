use crate::tests::{listen, server, server_with, Server};
use axum::extract::State;
use axum::response::{Html, Redirect};
use axum::routing::{get, post};
use axum::{Json, Router};
use reqwest::Method;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Shared<T> = Arc<Mutex<T>>;

/// A web page whose content the test can change. Empty content answers 404.
async fn website(content: &str) -> (String, Shared<String>) {
    let content: Shared<String> = Arc::new(Mutex::new(content.to_owned()));
    let answer = |State(c): State<Shared<String>>| async move {
        let body = c.lock().unwrap().clone();
        if body.is_empty() { Err(axum::http::StatusCode::NOT_FOUND) } else { Ok(Html(body)) }
    };
    let address = listen(Router::new().route("/", get(answer)).with_state(content.clone())).await;
    (format!("http://{address}/"), content)
}

async fn webhook() -> (String, Shared<Vec<Value>>) {
    let received: Shared<Vec<Value>> = Default::default();
    let save = |State(all): State<Shared<Vec<Value>>>, Json(body): Json<Value>| async move { all.lock().unwrap().push(body) };
    let address = listen(Router::new().route("/", post(save)).with_state(received.clone())).await;
    (format!("http://{address}/"), received)
}

/// A server that may read the fake pages, which live on this computer.
async fn local_server(more: &str) -> Server {
    server_with(&format!("[changes]\nallow_private_addresses = true\n{more}")).await
}

fn watch(url: &str, changes: Value) -> Value {
    let mut body = json!({
        "name": "Shop", "url": url, "every_minutes": 60, "part": null, "ignore": "", "alert_text": null, "active": true,
    });
    body.as_object_mut().unwrap().extend(changes.as_object().unwrap().clone());
    body
}

async fn add(s: &Server, cookie: &str, url: &str, changes: Value) -> u64 {
    let (status, body, _) = s.call(cookie, Method::POST, "/api/changes", watch(url, changes)).await;
    assert_eq!(status, 200, "{body}");
    body["id"].as_u64().unwrap()
}

async fn check(s: &Server, cookie: &str, id: u64) -> Value {
    let (status, body, _) = s.call(cookie, Method::POST, &format!("/api/changes/{id}/check"), Value::Null).await;
    assert_eq!(status, 200, "{body}");
    body["state"].clone()
}

async fn versions(s: &Server, cookie: &str, id: u64) -> Vec<Value> {
    let (_, body, _) = s.call(cookie, Method::GET, &format!("/api/changes/{id}/versions"), Value::Null).await;
    body.as_array().unwrap().clone()
}

async fn wait_for(received: &Shared<Vec<Value>>, count: usize) -> Vec<Value> {
    for _ in 0..50 {
        if received.lock().unwrap().len() >= count { break; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    received.lock().unwrap().clone()
}

#[tokio::test]
async fn a_change_is_saved_shown_and_sent() {
    let (hook, received) = webhook().await;
    let (url, content) = website("<h1>Shoes</h1><p>Price 10</p>").await;
    let s = local_server("").await;
    let admin = s.setup().await;
    s.call(&admin, Method::PUT, "/api/alerts", json!({ "enabled": true, "format": "json", "url": hook })).await;
    let id = add(&s, &admin, &url, json!({})).await;

    assert!(check(&s, &admin, id).await["last_change"].is_null(), "the first version is not a change");
    check(&s, &admin, id).await;
    assert_eq!(versions(&s, &admin, id).await.len(), 1, "an unchanged page adds nothing");
    *content.lock().unwrap() = "<h1>Shoes</h1><p>Price 12 &lt;new&gt;</p>".into();
    assert!(check(&s, &admin, id).await["last_change"].is_u64());

    let saved = versions(&s, &admin, id).await;
    assert_eq!((saved.len(), &saved[0]["lines"], &saved[1]["lines"]), (2, &json!([1, 1]), &Value::Null));
    let page = s.page(&admin, &format!("/changes/{id}")).await.1;
    assert!(page.contains("Price 12 &lt;new&gt;</ins>") && page.contains("Price 10</del>"), "{page}");
    let messages = wait_for(&received, 1).await;
    assert_eq!(messages[0]["event"], "changed");
    assert!(messages[0]["text"].as_str().unwrap().ends_with("1 line added, 1 line removed. New: Price 12 <new>"));
}

#[tokio::test]
async fn ignored_lines_and_other_parts_do_not_count() {
    let (url, content) = website("<p id=a>Same</p><p>Visitors: 1</p><p>x</p>").await;
    let s = local_server("").await;
    let admin = s.setup().await;
    let ignoring = add(&s, &admin, &url, json!({ "ignore": "visitors" })).await;
    let part = add(&s, &admin, &url, json!({ "part": "#a" })).await;
    for id in [ignoring, part] { check(&s, &admin, id).await; }
    *content.lock().unwrap() = "<p id=a>Same</p><p>Visitors: 2</p><p>x</p>".into();
    for id in [ignoring, part] { assert!(check(&s, &admin, id).await["last_change"].is_null()); }
}

#[tokio::test]
async fn alert_text_limits_messages_but_not_history() {
    let (hook, received) = webhook().await;
    let (url, content) = website("<p>Sold out</p>").await;
    let s = local_server("").await;
    let admin = s.setup().await;
    s.call(&admin, Method::PUT, "/api/alerts", json!({ "enabled": true, "format": "json", "url": hook })).await;
    let id = add(&s, &admin, &url, json!({ "alert_text": "in stock" })).await;
    for text in ["Sold out", "Coming soon", "Now In Stock"] {
        *content.lock().unwrap() = format!("<p>{text}</p>");
        check(&s, &admin, id).await;
    }
    assert_eq!(versions(&s, &admin, id).await.len(), 3);
    let messages = wait_for(&received, 1).await;
    assert_eq!(messages.len(), 1);
    assert!(messages[0]["text"].as_str().unwrap().contains("Now In Stock"));
}

#[tokio::test]
async fn an_unreadable_page_is_a_problem_not_a_change() {
    let (hook, received) = webhook().await;
    let (url, content) = website("<p>Hello</p>").await;
    let s = local_server("").await;
    let admin = s.setup().await;
    s.call(&admin, Method::PUT, "/api/alerts", json!({ "enabled": true, "format": "json", "url": hook })).await;
    let id = add(&s, &admin, &url, json!({})).await;
    check(&s, &admin, id).await;
    content.lock().unwrap().clear();
    for _ in 0..4 { assert_eq!(check(&s, &admin, id).await["error"], "HTTP 404"); }
    *content.lock().unwrap() = "<p>Hello</p>".into();
    let state = check(&s, &admin, id).await;
    assert!(state["error"].is_null() && state["last_change"].is_null());
    let messages = wait_for(&received, 1).await;
    assert_eq!((messages.len(), &messages[0]["event"]), (1, &json!("problem")), "one message per run of failures");
}

#[tokio::test]
async fn private_addresses_are_blocked_by_default() {
    let (url, _) = website("<p>secret</p>").await;
    let s = server().await;
    let admin = s.setup().await;
    let by_name = url.replace("127.0.0.1", "localhost");
    for url in [url, by_name] {
        let id = add(&s, &admin, &url, json!({})).await;
        assert_eq!(check(&s, &admin, id).await["error"], "Private network addresses are not allowed", "{url}");
    }
}

#[tokio::test]
async fn a_redirect_to_a_private_address_is_blocked() {
    // The first hop is allowed only because this client is told its address directly.
    let (secret, _) = website("<p>secret</p>").await;
    let hop = listen(Router::new().route("/", get(move || async move { Redirect::to(&secret) }))).await;
    let client = crate::public_web::public_client().unwrap();
    let error = client.get(format!("http://{hop}/")).send().await.unwrap_err();
    assert!(error.is_redirect());
}

#[tokio::test]
async fn only_the_newest_versions_are_kept() {
    let (url, content) = website("<p>0</p>").await;
    let s = local_server("keep_versions = 2").await;
    let admin = s.setup().await;
    let id = add(&s, &admin, &url, json!({})).await;
    for n in 0..4 {
        *content.lock().unwrap() = format!("<p>{n}</p>");
        check(&s, &admin, id).await;
    }
    let kept = versions(&s, &admin, id).await;
    assert_eq!(kept.len(), 2);
    let path = format!("/api/changes/{id}/versions/{}", kept[0]["at"]);
    let (_, newest, _) = s.call(&admin, Method::GET, &path, Value::Null).await;
    assert_eq!((&newest["text"], &newest["previous_text"]), (&json!("3\n"), &json!("2\n")));
}

#[tokio::test]
async fn changing_what_is_read_starts_over() {
    let (url, _) = website("<p id=a>A</p><p>B</p>").await;
    let s = local_server("").await;
    let admin = s.setup().await;
    let id = add(&s, &admin, &url, json!({})).await;
    check(&s, &admin, id).await;
    let path = format!("/api/changes/{id}");
    s.call(&admin, Method::PUT, &path, watch(&url, json!({ "name": "Renamed" }))).await;
    assert_eq!(versions(&s, &admin, id).await.len(), 1, "a new name keeps the history");
    s.call(&admin, Method::PUT, &path, watch(&url, json!({ "part": "#a" }))).await;
    assert_eq!(versions(&s, &admin, id).await.len(), 0);
    assert!(check(&s, &admin, id).await["last_change"].is_null());
}

#[tokio::test]
async fn the_scheduler_reads_new_pages_by_itself() {
    let (url, _) = website("<p>Hi</p>").await;
    let s = local_server("").await;
    let admin = s.setup().await;
    let id = add(&s, &admin, &url, json!({})).await;
    crate::start_jobs(&s.app);
    for _ in 0..60 {
        if !versions(&s, &admin, id).await.is_empty() { return; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never read");
}

#[tokio::test]
async fn bad_settings_are_refused() {
    let s = server().await;
    let admin = s.setup().await;
    for changes in [json!({ "name": "" }), json!({ "url": "ftp://example.com" }), json!({ "every_minutes": 0 }),
        json!({ "part": ">>" }), json!({ "ignore": "x".repeat(3000) })] {
        let sent = s.call(&admin, Method::POST, "/api/changes", watch("https://example.com", changes.clone())).await;
        assert_eq!(sent.0, 422, "{changes}");
    }
}

#[tokio::test]
async fn pages_follow_roles_and_deleting_removes_everything() {
    let (url, _) = website("<p>Hi</p>").await;
    let s = local_server("").await;
    let admin = s.setup().await;
    let form = format!("name=Shop&url={}&every_minutes=60&part=&ignore=&alert_text=", url.replace(':', "%3A").replace('/', "%2F"));
    assert_eq!(s.send_form(&admin, "/changes/new", form.leak()).await.0, 303);
    check(&s, &admin, 1).await;
    let at = versions(&s, &admin, 1).await[0]["at"].clone();
    let viewer = s.add_user(&admin, "viewer").await;
    for path in ["/changes".to_owned(), "/changes/1".into(), format!("/changes/1/versions/{at}")] {
        assert_eq!(s.page(&viewer, &path).await.0, 200, "{path}");
        assert!(s.page("", &path).await.1.contains("Sign in"), "{path}");
    }
    for path in ["/changes/new", "/changes/1/edit", "/changes/1/delete"] {
        assert_eq!(s.page(&admin, path).await.0, 200, "{path}");
        assert_eq!(s.page(&viewer, path).await.0, 403, "{path}");
    }
    for path in ["/changes/1/check", "/changes/1/pause", "/changes/1/delete"] {
        assert_eq!(s.send_form(&viewer, path, "").await.0, 403, "{path}");
    }
    assert_eq!(s.send_form(&admin, "/changes/1/delete", "").await.0, 303);
    assert_eq!(s.page(&admin, &format!("/changes/1/versions/{at}")).await.0, 404);
}
