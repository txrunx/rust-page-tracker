//! Reading other websites.

use reqwest::{Client, ClientBuilder, Response};

/// Reads at most `max` bytes, so a huge page can't fill memory.
pub async fn read_body(response: &mut Response, max: usize) -> std::result::Result<Vec<u8>, String> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "The page stopped loading".to_owned())? {
        let room = max - body.len();
        body.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if body.len() == max {
            break;
        }
    }
    Ok(body)
}

pub fn builder() -> ClientBuilder {
    Client::builder()
        .user_agent(concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION")))
        // Every check opens a new connection, or it would miss a server that stopped accepting them.
        .pool_max_idle_per_host(0)
}

/// Can reach any address, including ones inside the network.
pub fn open_client() -> std::result::Result<Client, String> {
    builder().build().map_err(|e| format!("cannot start the HTTP client: {e}"))
}

/// Why a page could not be loaded, in plain words.
pub fn explain(error: &reqwest::Error) -> String {
    let mut cause: Option<&dyn std::error::Error> = Some(error);
    while let Some(e) = cause {
        let text = e.to_string();
        if text == "no public address" || text == "redirect to a private address" {
            return "Private network addresses are not allowed".into();
        }
        cause = e.source();
    }
    if error.is_redirect() { "Too many redirects" } else { "Could not connect" }.into()
}

/// Turns the bytes of a page into text, in the encoding that it names.
pub fn decode(body: &[u8], content_type: &str, is_html: bool) -> String {
    use encoding_rs::{Encoding, UTF_8};
    let named = |text: &str| {
        let label = text.split("charset=").nth(1)?.trim_start_matches(['"', '\'']);
        let label = label.split(|c: char| !(c.is_ascii_alphanumeric() || "-_:".contains(c))).next()?;
        Encoding::for_label(label.as_bytes())
    };
    // Pages may name their encoding near the top instead of in the header.
    let top = || String::from_utf8_lossy(&body[..body.len().min(1024)]).to_ascii_lowercase();
    let encoding = named(content_type).or_else(|| if is_html { named(&top()) } else { None }).unwrap_or(UTF_8);
    encoding.decode(body).0.into_owned()
}
