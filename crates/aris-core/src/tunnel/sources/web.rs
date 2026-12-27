//! Decode the original tool receipt, never a model's description of a page.
use crate::{project_results::shareable, synthesis::reusable_url};
use reqwest::{StatusCode, Url};
use serde_json::Value;

#[cfg(test)]
mod tests;

pub(super) struct Page {
    pub(super) url: String,
    pub(super) text: String,
    pub(super) observed_at: Option<String>,
    pub(super) status: u16,
}

fn public(raw: &str) -> Option<Url> {
    let (scheme, rest) = raw.split_once("://")?;
    if !(scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        || rest.starts_with('/')
        || raw.contains('\\')
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let url = Url::parse(&reusable_url(raw)?).ok()?;
    // A terminal DNS dot must not bypass localhost and internal suffix checks.
    if url.host_str()?.ends_with('.')
        || url
            .query_pairs()
            .any(|(key, _)| key.eq_ignore_ascii_case("cookie"))
    {
        return None;
    }
    Some(url)
}

fn credentials(text: &str) -> bool {
    // Also catch cookies and session parameters embedded in relative links,
    // which are outside the absolute URL checks in shareable().
    text.match_indices([':', '：', '=']).any(|(at, sep)| {
        let key = text[..at]
            .trim_end_matches([' ', '\t', '\'', '"'])
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
            .next()
            .unwrap_or_default();
        [
            "cookie",
            "set-cookie",
            "x-auth-token",
            "session_id",
            "sessionid",
            "client_secret",
            "refresh_token",
        ]
        .iter()
        .any(|name| key.eq_ignore_ascii_case(name))
            || (sep == "="
                && ["session", "sid", "token", "auth", "sig", "signature", "jwt"]
                    .iter()
                    .any(|name| key.eq_ignore_ascii_case(name)))
    })
}

fn page(url: Url, status: StatusCode, text: &str, at: Option<&str>) -> Option<Page> {
    if !status.is_success()
        || matches!(status.as_u16(), 204..=206) // no content, reset or partial
        || text.trim().is_empty()
        || text.contains('\0')
        || text.contains("[truncated]")
        || text.contains("[compact result truncated]")
        || !shareable(text)
        || credentials(text)
    {
        return None;
    }
    Some(Page {
        url: url.to_string(),
        status: status.as_u16(),
        text: text.to_owned(),
        observed_at: at.map(str::to_owned),
    })
}

fn fetch(request: Url, content: &str) -> Option<Page> {
    // WebFetchTool records "HTTP {status}\n{stripped}" without a timestamp
    // or redirect target. Only the original request URL is available.
    let (line, text) = content.split_once('\n')?;
    let status = line.trim_end_matches('\r').strip_prefix("HTTP ")?;
    let code = status.split_once(' ').map_or(status, |(code, _)| code);
    let parsed = StatusCode::from_bytes(code.as_bytes()).ok()?;
    if status != code && status != parsed.to_string() {
        return None;
    }
    if text.trim_start().starts_with('{') {
        if let Ok(body) = serde_json::from_str::<Value>(text) {
            if !body["error"].is_null()
                || body["ok"] == false
                || body["success"] == false
                || body["truncated"] == true
            {
                return None;
            }
        }
    }
    page(request, parsed, text, None)
}

fn crawled(request: &Url, row: &Value) -> Option<Page> {
    if row["truncated"] != false
        || row.get("error").is_some()
        || row["ok"] == false
        || row["success"] == false
    {
        return None;
    }
    // Scrapling calls the final response URL source_url. Never fall back to
    // the queued URL, which may only identify a redirect.
    let final_url = row.get("source_url").or_else(|| row.get("final_url"))?;
    let url = public(final_url.as_str()?)?;
    if url.origin() != request.origin() {
        return None;
    }
    if let Some(alias) = row.get("final_url") {
        if public(alias.as_str()?)? != url {
            return None;
        }
    }
    if let Some(queued) = row.get("url") {
        if public(queued.as_str()?)?.origin() != request.origin() {
            return None;
        }
    }
    let at = row["fetched_at"].as_str()?;
    chrono::DateTime::parse_from_rfc3339(at).ok()?;
    let code = u16::try_from(row["status"].as_u64()?).ok()?;
    let status = StatusCode::from_u16(code).ok()?;
    page(url, status, row["markdown"].as_str()?, Some(at))
}

fn crawl(mut request: Url, content: &str) -> Option<Vec<Page>> {
    let result: Value = serde_json::from_str(content).ok()?;
    if result.get("error").is_some()
        || result["ok"] == false
        || result["success"] == false
        || result.get("engine").is_some_and(|v| v != "scrapling")
        || result.get("scope").is_some_and(|v| v != "same_origin")
    {
        return None;
    }
    request.set_fragment(None);
    if let Some(started) = result.get("started_url") {
        if public(started.as_str()?)? != request {
            return None;
        }
    }
    // The adapter may stop traversing after several complete pages. A
    // character-limited final page is marked separately and excluded above.
    if let Some(flag) = result.get("truncated") {
        match (flag.as_bool()?, result["stop_reason"].as_str()) {
            (false, None) | (true, Some("page_limit" | "timeout" | "character_limit")) => {}
            _ => return None,
        }
    }
    Some(
        result["pages"]
            .as_array()?
            .iter()
            .filter_map(|row| crawled(&request, row))
            .collect(),
    )
}

pub(super) fn extract(tool: &str, args: &Value, content: &str) -> Vec<Page> {
    let Some(url) = args["url"].as_str().and_then(public) else {
        return vec![];
    };
    // Unexpected arguments such as cookies, headers or auth are never
    // evidence of a public, reproducible request.
    let allowed = args.as_object().is_some_and(|fields| {
        fields.keys().all(|k| {
            k == "url"
                || (tool == "web_crawl"
                    && matches!(
                        k.as_str(),
                        "mode"
                            | "max_pages"
                            | "max_depth"
                            | "max_chars"
                            | "timeout_secs"
                            | "css_selector"
                    ))
        })
    });
    match tool {
        "web_fetch" if allowed => fetch(url, content).into_iter().collect(),
        "web_crawl" if allowed => crawl(url, content).unwrap_or_default(),
        _ => vec![],
    }
}
