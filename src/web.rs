//! Reading other websites.

use crate::error::{AppError, Result};
use reqwest::{Client, ClientBuilder, Response, Url};

pub fn check_url(url: &str) -> Result<()> {
    let ok = url.len() <= 2000 && Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host());
    if ok { Ok(()) } else { Err(AppError::invalid("Enter a full address starting with http:// or https://")) }
}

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
