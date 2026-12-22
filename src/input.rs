//! Form parts and checks for what people type, shared by the apps.

use crate::error::{AppError, Result};

pub fn check_url(url: &str) -> Result<()> {
    let ok = url.len() <= 2000 && url::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host());
    if ok { Ok(()) } else { Err(AppError::invalid("Enter a full address starting with http:// or https://")) }
}
