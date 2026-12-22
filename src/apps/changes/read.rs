//! Fetches a page and turns it into plain lines of text that can be compared.

use super::WatchSettings;
use crate::public_web::literal_is_private;
use crate::web::read_body;
use encoding_rs::{Encoding, UTF_8};
use reqwest::{Client, Url};
use scraper::{node::Element, ElementRef, Html, Node, Selector};
use std::error::Error;
use std::time::Duration;

const MAX_BODY: usize = 3 * 1024 * 1024;
const MAX_TEXT: usize = 500_000;
/// Real pages stay far below this; deeper ones are made to waste time.
const MAX_DEPTH: usize = 2000;
const LIMIT: Duration = Duration::from_secs(30);

pub async fn read(http: &Client, watch: &WatchSettings, allow_private: bool) -> Result<String, String> {
    let url = Url::parse(&watch.url).map_err(|_| "The address is not valid".to_owned())?;
    if !allow_private && literal_is_private(&url) {
        return Err("Private network addresses are not allowed".into());
    }
    let (body, content_type) = tokio::time::timeout(LIMIT, fetch(http, url))
        .await
        .unwrap_or_else(|_| Err(format!("No answer within {} s", LIMIT.as_secs())))?;
    let (part, ignore) = (watch.part.clone(), watch.ignore.clone());
    // Parsing a big page takes a while, so it runs off the async threads.
    tokio::task::spawn_blocking(move || to_text(&body, &content_type, part.as_deref(), &ignore))
        .await
        .map_err(|_| "The page could not be read".to_owned())?
}

async fn fetch(http: &Client, url: Url) -> Result<(Vec<u8>, String), String> {
    let mut response = http.get(url).send().await.map_err(|e| explain(&e))?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    let content_type = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("text/html");
    let content_type = content_type.to_ascii_lowercase();
    Ok((read_body(&mut response, MAX_BODY).await?, content_type))
}

fn explain(error: &reqwest::Error) -> String {
    let mut cause: Option<&dyn Error> = Some(error);
    while let Some(e) = cause {
        let text = e.to_string();
        if text == "no public address" || text == "redirect to a private address" {
            return "Private network addresses are not allowed".into();
        }
        cause = e.source();
    }
    if error.is_redirect() { "Too many redirects" } else { "Could not connect" }.into()
}

pub fn to_text(body: &[u8], content_type: &str, part: Option<&str>, ignore: &str) -> Result<String, String> {
    let kind = content_type.split(';').next().unwrap_or("").trim();
    let is_html = matches!(kind, "text/html" | "application/xhtml+xml");
    if !is_html && !kind.starts_with("text/") && !kind.ends_with("json") && !kind.ends_with("xml") {
        return Err(format!("Not a web page or text ({kind})"));
    }
    let text = decode(body, content_type, is_html);
    let raw = match (is_html, part) {
        (true, part) => visible_text(&text, part)?,
        (false, None) => text,
        (false, Some(_)) => return Err("A part can only be chosen on an HTML page".into()),
    };
    let ignore: Vec<String> = ignore.lines().map(|l| l.trim().to_lowercase()).filter(|l| !l.is_empty()).collect();
    let mut result = String::new();
    for line in raw.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() || ignore.iter().any(|i| line.to_lowercase().contains(i)) {
            continue;
        }
        if result.len() + line.len() >= MAX_TEXT {
            break;
        }
        result.push_str(&line);
        result.push('\n');
    }
    match (result.is_empty(), part) {
        (false, _) => Ok(result),
        (true, Some(_)) => Err("Nothing on the page matches the chosen part".into()),
        (true, None) => Err("No readable text. The page may be built by JavaScript".into()),
    }
}

fn decode(body: &[u8], content_type: &str, is_html: bool) -> String {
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

fn is_hidden(element: &Element) -> bool {
    matches!(element.name(), "script" | "style" | "noscript" | "template" | "head" | "svg" | "iframe")
}

/// Elements that start on their own line.
fn is_block(element: &Element) -> bool {
    matches!(element.name(),
        "address" | "article" | "aside" | "blockquote" | "br" | "button" | "dd" | "div" | "dl" | "dt" | "fieldset"
        | "figcaption" | "figure" | "footer" | "form" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "header" | "hr"
        | "li" | "main" | "nav" | "ol" | "option" | "p" | "pre" | "section" | "table" | "tr" | "ul")
}

/// Collects the text people can see, all of it or only inside `part` (a CSS selector).
fn visible_text(html: &str, part: Option<&str>) -> Result<String, String> {
    use ego_tree::iter::Edge;
    let selector = part.map(parse_part).transpose()?;
    let document = Html::parse_document(html);
    let mut text = String::new();
    let (mut depth, mut hidden, mut chosen) = (0usize, 0usize, 0usize);
    for edge in document.tree.root().traverse() {
        let (node, opening) = match edge {
            Edge::Open(node) => (node, true),
            Edge::Close(node) => (node, false),
        };
        match node.value() {
            Node::Element(element) => {
                depth = if opening { depth + 1 } else { depth - 1 };
                if depth > MAX_DEPTH {
                    return Err("The page is nested too deeply to read".into());
                }
                let step = |count: &mut usize| if opening { *count += 1 } else { *count -= 1 };
                if is_hidden(element) {
                    step(&mut hidden);
                }
                // Once inside the chosen part, only the depth matters until it closes.
                let matches = match &selector {
                    None => false,
                    Some(_) if chosen > 0 => true,
                    Some(s) => opening && ElementRef::wrap(node).is_some_and(|e| s.matches(&e)),
                };
                if matches {
                    step(&mut chosen);
                }
                if is_block(element) {
                    text.push('\n');
                } else if matches!(element.name(), "td" | "th") {
                    text.push(' ');
                }
            }
            Node::Text(content) if opening && hidden == 0 && (selector.is_none() || chosen > 0) => {
                // Line breaks in the source are only spaces to a reader.
                text.extend(content.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }));
            }
            _ => {}
        }
    }
    Ok(text)
}

pub fn parse_part(part: &str) -> Result<Selector, String> {
    Selector::parse(part).map_err(|_| "The page part is not a valid CSS selector, like #price or .news".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(body: &str, part: Option<&str>, ignore: &str) -> Result<String, String> {
        to_text(body.as_bytes(), "text/html; charset=utf-8", part, ignore)
    }

    #[test]
    fn only_visible_text_is_kept() {
        let page = "<html><head><title>T</title><style>a{}</style></head><body><h1>Big\n sale</h1><script>x()</script>
            <p>Price: <b>10</b> EUR</p><table><tr><td>A</td><td>B</td></tr></table></body></html>";
        assert_eq!(html(page, None, "").unwrap(), "Big sale\nPrice: 10 EUR\nA B\n");
    }

    #[test]
    fn a_part_of_the_page_can_be_chosen() {
        let page = "<div class=ad>Ad</div><div class=price>10 <div class=price>EUR</div></div><p>End</p><div class=price>20</div>";
        assert_eq!(html(page, Some(".price"), "").unwrap(), "10\nEUR\n20\n");
        assert!(html(page, Some("#missing"), "").unwrap_err().contains("Nothing on the page"));
        assert!(html(page, Some(">>"), "").unwrap_err().contains("CSS selector"));
    }

    #[test]
    fn ignored_lines_are_left_out() {
        assert_eq!(html("<p>News</p><p>Updated 12:01</p>", None, "updated\n\n").unwrap(), "News\n");
    }

    #[test]
    fn other_encodings_are_understood() {
        assert_eq!(to_text(b"<p>caf\xe9</p>", "text/html; charset=iso-8859-1", None, "").unwrap(), "café\n");
        assert_eq!(to_text(b"<meta charset='windows-1252'><p>caf\xe9</p>", "text/html", None, "").unwrap(), "café\n");
    }

    #[test]
    fn text_and_json_work_but_images_do_not() {
        assert_eq!(to_text(b"{\n \"a\": 1\n}", "application/json", None, "").unwrap(), "{\n\"a\": 1\n}\n");
        assert!(to_text(b"x", "image/png", None, "").is_err());
    }

    #[test]
    fn hostile_nesting_is_refused() {
        assert!(html(&"<div>".repeat(5000), None, "").unwrap_err().contains("nested"));
    }
}
