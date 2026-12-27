//! Read-only, workspace-scoped inspection. A missing response model is
//! different from a response that confirmed or changed the request name.
use aris_core::model_usage::TimedReceipt;
use aris_llm::{AttemptRoute, AttemptStatus, LlmProtocol};
use std::io::{Result, Write};

fn kei_log(row: &TimedReceipt) -> Option<reqwest::Url> {
    let info = row.payload.transport.as_ref()?;
    let id = info.kei_request_id.as_deref()?;
    if !info.kei_gateway
        || id.is_empty()
        || row.payload.usage.request_id.as_deref() != Some(id)
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.:".contains(&c))
    {
        return None;
    }
    let finished = chrono::DateTime::parse_from_rfc3339(row.occurred_at.as_deref()?)
        .ok()?
        .timestamp_millis();
    let elapsed = i64::try_from(info.elapsed_ms).ok()?;
    // Include the complete request and allow for clock skew between the two hosts.
    let start = finished.checked_sub(elapsed)?.checked_sub(600_000)?.max(0);
    let end = finished.checked_add(600_000)?;
    let id = if id.bytes().all(|b| b.is_ascii_digit()) {
        format!("\"{id}\"")
    } else {
        id.into()
    };
    let mut url = reqwest::Url::parse("https://kei-code.com/usage-logs/common").ok()?;
    url.query_pairs_mut()
        .append_pair("requestId", &id)
        .append_pair("startTime", &start.to_string())
        .append_pair("endTime", &end.to_string());
    Some(url)
}

pub(crate) fn mismatch(row: &TimedReceipt) -> bool {
    let payload = &row.payload;
    let Some(request) = payload.usage.requested_model.as_deref() else {
        return false;
    };
    let assigned = payload
        .transport
        .as_ref()
        .and_then(|t| t.assigned_model.as_deref());
    assigned.is_some_and(|a| a != request)
        || payload
            .usage
            .reported_model
            .as_deref()
            .is_some_and(|r| r != request)
}

fn skipped(row: &TimedReceipt) -> &[aris_llm::SkippedRoute] {
    row.payload
        .transport
        .as_ref()
        .map_or(&[], |t| t.skipped_routes.as_slice())
}

pub(crate) fn write_summary(mut out: impl Write, rows: &[TimedReceipt]) -> Result<()> {
    let show_skips = rows.iter().any(|row| !skipped(row).is_empty());
    let title = if show_skips {
        "\t跳过的线路（未请求）"
    } else {
        ""
    };
    writeln!(out, "时间\t请求模型\t返回模型\t请求 ID{title}")?;
    for row in rows {
        let usage = &row.payload.usage;
        write!(
            out,
            "{}\t{}\t{}\t{}",
            row.occurred_at.as_deref().unwrap_or("—"),
            usage.requested_model.as_deref().unwrap_or("未记录"),
            usage.reported_model.as_deref().unwrap_or("未报告"),
            usage.request_id.as_deref().unwrap_or("—")
        )?;
        if show_skips {
            let routes = skipped(row);
            if routes.is_empty() {
                write!(out, "\t—")?;
            } else {
                let names = routes
                    .iter()
                    .map(|route| route.model.as_str())
                    .collect::<Vec<_>>();
                write!(out, "\t{}", names.join("、"))?;
            }
        }
        writeln!(out)?;
    }
    Ok(())
}

pub(crate) fn write_attempts(mut out: impl Write, rows: &[TimedReceipt]) -> Result<()> {
    for row in rows {
        let payload = &row.payload;
        let Some(detail) = &payload.transport else {
            continue;
        };
        let usage = &payload.usage;
        let protocol = match usage.protocol {
            LlmProtocol::Responses => "Responses",
            LlmProtocol::ChatCompletions => "Chat Completions",
        };
        let stage = match payload.stage.as_deref().unwrap_or("—") {
            "admin" => "Admin",
            "chat" => "聊天",
            "worker" => "子智能体",
            "reviewer" => "复盘",
            "optimizer" => "优化",
            "planner" => "规划",
            "connection-test" => "连接测试",
            other => other,
        };
        let route = match detail.route {
            AttemptRoute::Primary => "首选线路",
            AttemptRoute::ProtocolRetry => "协议重试",
            AttemptRoute::Fallback => "备用线路",
        };
        let status = match detail.status {
            AttemptStatus::Success => "成功",
            AttemptStatus::Cancelled => "已取消",
            AttemptStatus::Timeout => "超时",
            AttemptStatus::Failed => "失败",
            AttemptStatus::Truncated => "截断",
        };
        let code = detail
            .http_status
            .map(|n| format!(" HTTP {n}"))
            .unwrap_or_default();
        writeln!(
            out,
            "{}  {stage} · {route} #{} · {protocol} · {status}{code} · {} ms",
            row.occurred_at.as_deref().unwrap_or("—"),
            detail.attempt,
            detail.elapsed_ms
        )?;
        writeln!(
            out,
            "  指派 {} → 请求 {} → 回执 {}{}",
            detail.assigned_model.as_deref().unwrap_or("未记录"),
            usage.requested_model.as_deref().unwrap_or("未记录"),
            usage.reported_model.as_deref().unwrap_or("未回传"),
            if mismatch(row) {
                "  [模型名有差异]"
            } else {
                ""
            }
        )?;
        for route in &detail.skipped_routes {
            let health =
                crate::kei_failover::health_summary(&serde_json::json!(route.health), true);
            writeln!(out, "  跳过 {}（未发出请求） · {health}", route.model)?;
        }
        let count = |n: Option<u64>| n.map(|v| v.to_string()).unwrap_or_else(|| "—".into());
        writeln!(
            out,
            "  Token  输入 {} · 输出 {} · 缓存读取 {} · 缓存写入 {}",
            count(usage.input_tokens),
            count(usage.output_tokens),
            count(usage.cache_read_tokens),
            count(usage.cache_write_tokens)
        )?;
        for (label, value) in [
            ("会话", &payload.session_id),
            ("轮次", &row.turn_id),
            ("请求 ID", &usage.request_id),
            ("网关 ID", &usage.gateway_request_id),
            ("上游请求 ID", &usage.upstream_request_id),
            ("响应 ID", &usage.response_id),
        ] {
            if let Some(value) = value {
                writeln!(out, "  {label}  {value}")?;
            }
        }
        writeln!(out, "  调用 ID  {}", detail.call_id)?;
        if let Some(link) = kei_log(row) {
            writeln!(out, "  KEI 日志  {link}")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;

    #[test]
    fn skipped_routes_stay_on_one_actual_receipt_and_keep_the_historical_interval() {
        let row:TimedReceipt=serde_json::from_value(json!({
            "occurred_at":"2023-11-14T22:13:30Z",
            "payload":{"workspace":".","stage":"admin",
            "transport":{"call_id":"call","attempt":1,"elapsed_ms":52,"route":"fallback",
                "assigned_model":"primary","status":"success","http_status":200,"metered":true,
                "skipped_routes":[
                    {"model":"primary","state":"cooldown","reason":"server_error","http_status":503,"retry_after_secs":50,"failures":1,"last_failure_at_ms":1700000000000i64},
                    {"model":"alternative","state":"cooldown","reason":"timeout","retry_after_secs":10,"failures":2,"last_failure_at_ms":1700000000000i64}
                ]},
            "usage":{"model":"final","requested_model":"final","protocol":"chat_completions","input_tokens":3}}
        })).unwrap();
        let rows = [row];
        let mut compact = vec![];
        write_summary(&mut compact, &rows).unwrap();
        let compact = String::from_utf8(compact).unwrap();
        assert_eq!(compact.lines().count(), 2);
        assert!(compact.contains("primary、alternative"));
        let mut detail = vec![];
        write_attempts(&mut detail, &rows).unwrap();
        let detail = String::from_utf8(detail).unwrap();
        assert_eq!(detail.matches("调用 ID").count(), 1);
        assert_eq!(detail.matches("Token  输入").count(), 1);
        for text in [
            "备用线路 #1",
            "跳过 primary（未发出请求）",
            "当时冷却剩余 50 秒",
            "服务端异常 HTTP 503",
            "2023-11-14T22:13:20Z",
            "请求超时",
            "失败 2 次",
        ] {
            assert!(detail.contains(text), "{text}");
        }
    }

    #[test]
    fn compares_only_verified_models_and_distinguishes_zero_from_unknown() {
        let mut row:TimedReceipt=serde_json::from_value(json!({
            "occurred_at":"2026-11-20T12:00:01Z","turn_id":"turn-a",
            "payload":{"workspace":".","session_id":"worker","stage":"worker",
            "transport":{"call_id":"call","attempt":2,"elapsed_ms":52,"route":"protocol_retry",
                "assigned_model":"model-a","status":"success","http_status":200,"metered":true},
            "usage":{"model":"effective-only","requested_model":"model-a","protocol":"chat_completions",
                "cache_read_tokens":0,"gateway_request_id":"gateway-1"}}
        })).unwrap();
        assert!(!mismatch(&row));
        let mut out = Vec::new();
        write_attempts(&mut out, std::slice::from_ref(&row)).unwrap();
        let text = String::from_utf8(out).unwrap();
        for label in [
            "回执 未回传",
            "协议重试 #2",
            "缓存读取 0",
            "输入 —",
            "52 ms",
            "gateway-1",
            "turn-a",
        ] {
            assert!(text.contains(label), "{label}");
        }
        assert!(!text.contains("effective-only"));
        row.payload.usage.request_id = Some("2026abc".into());
        let info = row.payload.transport.as_mut().unwrap();
        info.kei_request_id = Some("2026abc".into());
        assert!(kei_log(&row).is_none());
        row.payload.transport.as_mut().unwrap().kei_gateway = true;
        let url = kei_log(&row).unwrap();
        assert!(url
            .as_str()
            .starts_with("https://kei-code.com/usage-logs/common?requestId=2026abc&startTime="));
        let times: Vec<_> = url
            .query_pairs()
            .skip(1)
            .map(|(_, t)| t.parse::<i64>().unwrap())
            .collect();
        assert_eq!(times[1] - times[0], 1_200_052);
        row.payload.usage.request_id = Some("other".into());
        assert!(kei_log(&row).is_none());
        row.payload.usage.reported_model = Some("model-b".into());
        assert!(mismatch(&row));
        row.payload.usage.requested_model = Some("model-b".into());
        assert!(mismatch(&row));
        row.payload.usage.requested_model = None;
        assert!(!mismatch(&row));
        let cli = crate::Cli::try_parse_from([
            "aris",
            "receipts",
            "--attempts",
            "--turn",
            "turn-a",
            "--mismatched",
            "--json",
        ])
        .unwrap();
        assert!(
            matches!(cli.command,Some(crate::Commands::Receipts{attempts:true,turn:Some(id),mismatched:true,json:true,..}) if id=="turn-a")
        );
    }
}
