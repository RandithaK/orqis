use crate::tools::shell::truncate_output;
use crate::traits::CoreError;
use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::Duration;
use url::Url;

const DEFAULT_DDG_HTML_URL: &str = "https://html.duckduckgo.com/html/";
const USER_AGENT: &str = "Orqis/0.1 (local desktop assistant; +https://github.com/RandithaK/orqis)";

fn is_test_fakes() -> bool {
    if let Ok(val) = std::env::var("ORQIS_TEST_FAKES") {
        let lower = val.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "0" | "false" | "no" | "off") {
            return false;
        }
        if matches!(lower.as_str(), "1" | "true" | "yes" | "on") {
            return true;
        }
    }
    cfg!(feature = "test-fakes")
}

fn decode_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        if let Some(semi) = rest.find(';') {
            let entity = &rest[1..semi];
            let replacement = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" | "#x27" => Some('\''),
                "nbsp" => Some(' '),
                "mdash" => Some('—'),
                "ndash" => Some('–'),
                "hellip" => Some('…'),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = replacement {
                out.push(ch);
                rest = &rest[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &rest[1..];
    }
    out.push_str(rest);
    out
}

pub fn html_to_text(html: &str) -> (Option<String>, String) {
    static RE_TITLE: OnceLock<Regex> = OnceLock::new();
    static RE_NOISE: OnceLock<Regex> = OnceLock::new();
    static RE_BLOCK: OnceLock<Regex> = OnceLock::new();
    static RE_TAGS: OnceLock<Regex> = OnceLock::new();
    static RE_HSPACE: OnceLock<Regex> = OnceLock::new();

    let re_title = RE_TITLE.get_or_init(|| {
        Regex::new(r"(?is)<title[^>]*>(.*?)</title>").expect("valid title regex")
    });
    let re_noise = RE_NOISE.get_or_init(|| {
        Regex::new(r"(?is)<!--.*?-->|<script\b[^>]*>.*?</script>|<style\b[^>]*>.*?</style>|<noscript\b[^>]*>.*?</noscript>|<svg\b[^>]*>.*?</svg>").expect("valid noise regex")
    });
    let re_block = RE_BLOCK.get_or_init(|| {
        Regex::new(r"(?is)</?(?:p|div|br|hr|li|tr|td|th|h[1-6]|section|article|header|footer|aside|blockquote|pre|nav|main|ul|ol|dl|dt|dd)\b[^>]*>").expect("valid block regex")
    });
    let re_tags = RE_TAGS.get_or_init(|| Regex::new(r"(?is)<[^>]+>").expect("valid tag regex"));
    let re_hspace =
        RE_HSPACE.get_or_init(|| Regex::new(r"[^\S\r\n]+").expect("valid hspace regex"));

    let title = re_title
        .captures(html)
        .and_then(|c| c.get(1))
        .map(|m| {
            let cleaned = re_tags.replace_all(m.as_str(), "");
            decode_entities(cleaned.trim())
        })
        .filter(|s| !s.is_empty());

    let stripped = re_noise.replace_all(html, " ");
    let with_breaks = re_block.replace_all(&stripped, "\n");
    let no_tags = re_tags.replace_all(&with_breaks, " ");
    let decoded = decode_entities(&no_tags);

    let mut lines = Vec::new();
    let mut blank_run = 0usize;
    for raw_line in decoded.lines() {
        let normalized = re_hspace.replace_all(raw_line.trim(), " ");
        let trimmed = normalized.trim();
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !lines.is_empty() {
                lines.push(String::new());
            }
        } else {
            blank_run = 0;
            lines.push(trimmed.to_string());
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }

    (title, lines.join("\n"))
}

fn unwrap_ddg_href(raw_href: &str) -> String {
    let decoded = decode_entities(raw_href.trim());
    let candidate = if decoded.starts_with("//") {
        format!("https:{decoded}")
    } else if decoded.starts_with('/') {
        format!("https://duckduckgo.com{decoded}")
    } else {
        decoded.clone()
    };

    if let Ok(parsed) = Url::parse(&candidate) {
        if parsed.path().contains("/l/") {
            for (k, v) in parsed.query_pairs() {
                if k == "uddg" && !v.is_empty() {
                    return v.into_owned();
                }
            }
        }
    }
    candidate
}

fn parse_ddg_html(html: &str, max_results: usize) -> Vec<Value> {
    static RE_LINK: OnceLock<Regex> = OnceLock::new();
    static RE_SNIPPET: OnceLock<Regex> = OnceLock::new();
    static RE_TAGS: OnceLock<Regex> = OnceLock::new();

    let re_link = RE_LINK.get_or_init(|| {
        Regex::new(r#"(?is)<a\b[^>]*class="[^"]*result__a[^"]*"[^>]*href="([^"]*)"[^>]*>(.*?)</a>"#)
            .expect("valid ddg link regex")
    });
    let re_snippet = RE_SNIPPET.get_or_init(|| {
        Regex::new(r#"(?is)<(?:a|div|span)\b[^>]*class="[^"]*result__snippet[^"]*"[^>]*>(.*?)</(?:a|div|span)>"#)
            .expect("valid ddg snippet regex")
    });
    let re_tags = RE_TAGS.get_or_init(|| Regex::new(r"(?is)<[^>]+>").expect("valid tag regex"));

    let links: Vec<(usize, String, String)> = re_link
        .captures_iter(html)
        .filter_map(|cap| {
            let full = cap.get(0)?;
            let href = cap.get(1)?.as_str();
            let title_raw = cap.get(2)?.as_str();
            let url = unwrap_ddg_href(href);
            let title = decode_entities(re_tags.replace_all(title_raw, "").trim());
            if url.is_empty() || title.is_empty() {
                None
            } else {
                Some((full.end(), title, url))
            }
        })
        .collect();

    let snippets: Vec<(usize, String)> = re_snippet
        .captures_iter(html)
        .filter_map(|cap| {
            let full = cap.get(0)?;
            let body = cap.get(1)?.as_str();
            let clean = decode_entities(re_tags.replace_all(body, "").trim());
            Some((full.start(), clean))
        })
        .collect();

    let mut results = Vec::new();
    for (idx, (pos, title, url)) in links.iter().enumerate() {
        let next_pos = links.get(idx + 1).map(|(p, _, _)| *p).unwrap_or(usize::MAX);
        let snippet = snippets
            .iter()
            .find(|(sp, _)| *sp >= *pos && *sp < next_pos)
            .map(|(_, s)| s.clone())
            .unwrap_or_default();

        results.push(json!({
            "title": title,
            "url": url,
            "snippet": snippet,
        }));
        if results.len() >= max_results {
            break;
        }
    }
    results
}

fn build_http_client() -> Result<reqwest::Client, CoreError> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(5))
        .user_agent(USER_AGENT)
        .build()
        .map_err(CoreError::Http)
}

pub async fn web_search(
    query: &str,
    max_results: usize,
    max_output_chars: usize,
    search_url: Option<&str>,
) -> Result<Value, CoreError> {
    let q = query.trim();
    if q.is_empty() {
        return Err(CoreError::Tool("query is required".to_string()));
    }
    let limit = max_results.clamp(1, 20);

    if is_test_fakes() {
        let results: Vec<Value> = (1..=limit.min(3))
            .map(|i| {
                json!({
                    "title": format!("Result {i} for {q}"),
                    "url": format!("https://example.com/search/{i}"),
                    "snippet": truncate_output(
                        &format!("Deterministic offline search summary #{i} for '{q}'."),
                        max_output_chars.max(100),
                    ),
                })
            })
            .collect();
        return Ok(json!({
            "query": q,
            "results": results,
            "fake": true,
        }));
    }

    let endpoint = search_url
        .map(str::to_string)
        .or_else(|| std::env::var("ORQIS_WEB_SEARCH_URL").ok())
        .unwrap_or_else(|| DEFAULT_DDG_HTML_URL.to_string());

    let client = build_http_client()?;
    let resp = client
        .get(&endpoint)
        .query(&[("q", q)])
        .send()
        .await
        .map_err(|e| CoreError::Tool(format!("Web search failed: {e}")))?;

    if !resp.status().is_success() {
        return Err(CoreError::Tool(format!(
            "Web search returned HTTP {}",
            resp.status().as_u16()
        )));
    }

    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    let body = resp
        .text()
        .await
        .map_err(|e| CoreError::Tool(format!("Could not read search response: {e}")))?;

    let mut results = if content_type.contains("application/json") {
        let parsed: Value = serde_json::from_str(&body)
            .map_err(|e| CoreError::Tool(format!("Invalid search JSON: {e}")))?;
        parsed
            .get("results")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .take(limit)
                    .filter_map(|item| {
                        let title = item.get("title")?.as_str()?.trim();
                        let url = item.get("url")?.as_str()?.trim();
                        let snippet = item
                            .get("snippet")
                            .or_else(|| item.get("content"))
                            .and_then(|s| s.as_str())
                            .unwrap_or("")
                            .trim();
                        Some(json!({
                            "title": title,
                            "url": url,
                            "snippet": snippet,
                        }))
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        parse_ddg_html(&body, limit)
    };

    // Keep total serialized result size under max_output_chars
    let per_snippet_cap = (max_output_chars / limit.max(1)).max(120);
    for item in &mut results {
        if let Some(snip) = item.get("snippet").and_then(|v| v.as_str()) {
            let capped = truncate_output(snip, per_snippet_cap);
            if let Some(obj) = item.as_object_mut() {
                obj.insert("snippet".to_string(), Value::String(capped));
            }
        }
    }

    Ok(json!({
        "query": q,
        "results": results,
    }))
}

pub async fn web_fetch(url_str: &str, max_output_chars: usize) -> Result<Value, CoreError> {
    let raw = url_str.trim();
    if raw.is_empty() {
        return Err(CoreError::Tool("url is required".to_string()));
    }
    let parsed =
        Url::parse(raw).map_err(|e| CoreError::Tool(format!("Invalid URL '{raw}': {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(CoreError::Tool(
            "Only http:// and https:// URLs are supported".to_string(),
        ));
    }

    if is_test_fakes() {
        let content = truncate_output(
            &format!("Deterministic offline web_fetch content for {}.", parsed),
            max_output_chars,
        );
        return Ok(json!({
            "url": parsed.to_string(),
            "status": 200,
            "title": "Example Page",
            "content": content,
            "truncated": false,
            "fake": true,
        }));
    }

    let client = build_http_client()?;
    let resp = client
        .get(parsed.clone())
        .send()
        .await
        .map_err(|e| CoreError::Tool(format!("Failed to fetch '{raw}': {e}")))?;

    let status = resp.status().as_u16();
    let final_url = resp.url().to_string();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    let body = resp
        .text()
        .await
        .map_err(|e| CoreError::Tool(format!("Failed to read response body: {e}")))?;

    let (title, raw_text) = if content_type.contains("html") || body.trim_start().starts_with('<') {
        html_to_text(&body)
    } else {
        (None, body)
    };

    let char_len = raw_text.chars().count();
    let truncated = char_len > max_output_chars;
    let content = truncate_output(&raw_text, max_output_chars);

    Ok(json!({
        "url": final_url,
        "status": status,
        "title": title,
        "content": content,
        "truncated": truncated,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_to_text_strips_scripts_styles_and_decodes_entities() {
        let html = r#"
        <html>
          <head><title>Orqis &amp; Docs</title><style>body { color: red; }</style></head>
          <body>
            <!-- comment -->
            <h1>Hello &lt;World&gt;</h1>
            <script>console.log("secret");</script>
            <p>Line one &mdash; with &#39;quotes&#39;.</p>
            <div>Line two</div>
          </body>
        </html>"#;
        let (title, text) = html_to_text(html);
        assert_eq!(title.as_deref(), Some("Orqis & Docs"));
        assert!(text.contains("Hello <World>"));
        assert!(text.contains("Line one — with 'quotes'."));
        assert!(text.contains("Line two"));
        assert!(!text.contains("console.log"));
        assert!(!text.contains("color: red"));
        assert!(!text.contains("comment"));
    }

    #[test]
    fn parse_ddg_html_extracts_links_and_snippets() {
        let sample = r##"
        <div class="result">
          <a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Frust-lang.org%2F&amp;rut=1">Rust Programming</a>
          <a class="result__snippet" href="#">Systems programming &amp; safety.</a>
        </div>"##;
        let results = parse_ddg_html(sample, 5);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["title"], "Rust Programming");
        assert_eq!(results[0]["url"], "https://rust-lang.org/");
        assert_eq!(results[0]["snippet"], "Systems programming & safety.");
    }
}
