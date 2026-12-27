use super::*;
use serde_json::json;

const ROOT: &str = "https://example.org/article";
const WHEN: &str = "2026-11-16T12:03:04.183421+00:00";

fn row() -> Value {
    json!({
        "url": ROOT, "source_url":"https://example.org/story", "status":200,
        "fetched_at":WHEN, "markdown":"# 原始页面\n\n含表格和脚注。", "truncated":false
    })
}

fn pages(result: Value) -> Vec<Page> {
    extract("web_crawl", &json!({"url":ROOT}), &result.to_string())
}

#[test]
fn fetch_keeps_the_entire_original_body_and_has_no_synthetic_timestamp() {
    let body = format!("{}最后一行", "正文证据。".repeat(30_000));
    let found = extract(
        "web_fetch",
        &json!({"url":ROOT}),
        &format!("HTTP 200 OK\n{body}"),
    );
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].url, ROOT);
    assert_eq!(found[0].text, body);
    assert_eq!(found[0].status, 200);
    assert!(found[0].observed_at.is_none());
}

#[test]
fn fetch_rejects_failures_partial_content_and_sensitive_material() {
    let args = json!({"url":ROOT});
    for content in [
        "HTTP 403 Forbidden\nHTTP 200 OK\nnot the response header",
        "HTTP 206 Partial Content\npartial",
        "HTTP 302 Found\nredirect",
        "HTTP 2000\nbad",
        "HTTP 200 OK",
        "HTTP 200 OK\n  ",
        "HTTP 200 OK\n{\"error\":\"not authorized\"}",
        "HTTP 200 OK\npartial…[truncated]",
        "HTTP 200 OK\n…[compact result truncated]…",
        "HTTP 200 OK\nbroken\0record",
        "HTTP 200 OK\nAuthorization: Basic hidden",
        "HTTP 200 OK\nSet-Cookie: identity=hidden",
        "HTTP 200 OK\n[download](/file?token=hidden)",
        "HTTP 200 OK\n[document](https://example.org/file?signature=hidden)",
        "HTTP 200 OK\n[local](http://127.0.0.1/dashboard)",
    ] {
        assert!(extract("web_fetch", &args, content).is_empty(), "{content}");
    }
    for url in [
        "file:///news",
        "https:////example.org/news",
        "https:/example.org/news?link=http://example.org",
        "http://localhost./",
        "https://[::1]/",
        "https://user:pass@example.org/",
        "https://example.org/news?access_token=hidden",
        "https://example.org/news?%63ookie=hidden",
        "https://example.org/news#token=hidden",
    ] {
        assert!(extract("web_fetch", &json!({"url":url}), "HTTP 200 OK\ntext").is_empty());
    }
    let auth = json!({"url":ROOT,"headers":{"Authorization":"hidden"}});
    assert!(extract("web_fetch", &auth, "HTTP 200 OK\ntext").is_empty());
    assert!(extract("other", &args, "HTTP 200 OK\ntext").is_empty());
}

#[test]
fn complete_crawl_pages_keep_the_response_urls_and_original_times() {
    let mut other = row();
    other["source_url"] = json!("https://example.org/second");
    other["markdown"] = json!("Next page.");
    let mut partial = row();
    partial["truncated"] = json!(true);
    let result = json!({
        "engine":"scrapling", "scope":"same_origin", "started_url":ROOT,
        "pages":[row(),other,partial], "truncated":true,"stop_reason":"character_limit",
        "failures":[{"url":ROOT,"category":"http_error","status":404}]
    });
    let found = pages(result);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].url, "https://example.org/story");
    assert_eq!(found[0].observed_at.as_deref(), Some(WHEN));
    assert_eq!(found[0].text, "# 原始页面\n\n含表格和脚注。");
    assert_eq!(found[1].url, "https://example.org/second");
    assert_eq!(found[1].text, "Next page.");
}

#[test]
fn bad_crawl_rows_never_authorize_private_or_incomplete_content() {
    for (key, value) in [
        ("url", json!("https://example.org/private?api_key=hidden")),
        ("source_url", json!("https://outside.example.com/story")),
        ("source_url", json!("https://example.org/story?sig=hidden")),
        ("source_url", Value::Null),
        ("final_url", json!("https://example.org/other")),
        ("fetched_at", json!("not a date")),
        ("status", json!(301)),
        ("status", json!(65_736)),
        ("truncated", Value::Null),
        ("error", json!("bad")),
        ("markdown", json!("Bearer hidden")),
    ] {
        let mut bad = row();
        bad[key] = value;
        assert!(pages(json!({"pages":[bad]})).is_empty(), "{key}");
    }
    assert!(pages(json!({"pages":[row()],"error":{"message":"failed"}})).is_empty());
    assert!(pages(json!({"pages":[row()],"started_url":"https://example.org/wrong"})).is_empty());
    assert!(pages(json!({"pages":[row()],"truncated":true})).is_empty());
    assert!(extract("web_crawl", &json!({"url":ROOT}), "{\"pages\":[").is_empty());
}
