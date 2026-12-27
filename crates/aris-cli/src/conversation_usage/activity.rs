//! The old delivery's observed workload is independent of this dispatch's
//! forecast. Compare actual receipts only; separate work from transport retries.
use super::{range, usd, Followup, Summary};
use aris_core::synthesis::impact::estimate::conversation::{Activity, Cost};
use aris_llm::AttemptRoute;

fn charge(value: &Summary) -> Option<f64> {
    value.billed_usd.filter(|n| {
        value.billing == "matched"
            && value.matched_attempts == value.attempts
            && value.attempts > 0
            && !value.incomplete
            && n.is_finite()
            && *n >= 0.
    })
}

fn cost(c: &Cost, billing: bool) -> String {
    let mut out = format!("参考 {}", range(c.low_usd, c.high_usd));
    if billing {
        if let Some(n) = c.billed_usd.filter(|_| c.matched_attempts == c.attempts) {
            out.push_str(&format!(" · 额度折算 {}", usd(n)));
        } else {
            out.push_str(&format!(
                " · 日志匹配 {}/{}",
                c.matched_attempts, c.attempts
            ));
        }
    }
    out
}

fn label(kind: &str) -> &'static str {
    match kind {
        "admin" => "Admin 派工",
        "work" => "执行任务",
        "cowork" => "临时协作",
        "consult" => "讨论答复",
        "peer" => "协作跟进",
        "resume" => "补参续办",
        "final_review" => "最终复核",
        _ => "未记录开工原因",
    }
}

fn changes(previous: &Summary, current: &Summary, billing: bool) -> Option<String> {
    if previous.incomplete || current.incomplete || previous.attempts == 0 || current.attempts == 0
    {
        return None;
    }
    let mut parts = vec![];
    let a = previous.calls;
    let b = current.calls;
    let r = previous.attempts.checked_sub(a)?;
    let s = current.attempts.checked_sub(b)?;
    if a != b {
        parts.push(format!("调用 {a} → {b} 次"));
    }
    if r != s {
        parts.push(format!("额外请求 {r} → {s} 次"));
    }
    if let (Some(before), Some(after)) = (previous.input_tokens, current.input_tokens) {
        if before != after || current.attempts != previous.attempts {
            parts.push(format!(
                "平均每次输入 {:.1} → {:.1} Token",
                before as f64 / previous.attempts as f64,
                after as f64 / current.attempts as f64
            ));
        }
    }
    for (key, x, y) in [
        (
            "缓存读取",
            previous.cache_read_tokens,
            current.cache_read_tokens,
        ),
        ("输出", previous.output_tokens, current.output_tokens),
    ] {
        if let (Some(x), Some(y)) = (x, y) {
            if x != y {
                parts.push(format!("{key} {x} → {y} Token"));
            }
        }
    }
    if billing {
        if let (Some(before), Some(after)) = (charge(previous), charge(current)) {
            let delta = after - before;
            if delta != 0. {
                let direction = if delta > 0. { "增加" } else { "减少" };
                parts.push(format!("额度折算{direction} {}", usd(delta.abs())));
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub(super) fn highlights(lines: &mut Vec<String>, plan: &Followup, billing: bool) {
    for role in &plan.roles {
        let Some(previous) = &role.activity.previous else {
            continue;
        };
        if let Some(note) = changes(previous, &role.actual, billing) {
            lines.push(format!("  {} · 上次交付 → 本次续办 · {note}", role.name));
        }
    }
}

pub(super) fn details(
    lines: &mut Vec<String>,
    activity: &Activity,
    summary: &Summary,
    billing: bool,
) {
    if summary.attempts == 0 && activity.turns.is_empty() {
        return;
    }
    if !activity.previous_models.is_empty() {
        lines.push(format!(
            "  上次交付请求模型 · {}",
            activity.previous_models.join("、")
        ));
    }
    for (index, turn) in activity.turns.iter().enumerate() {
        let t = &turn.actual;
        let meter = if t.incomplete {
            "回执不完整".into()
        } else {
            range(t.low_usd, t.high_usd)
        };
        let mut row = format!(
            "  第 {} 轮 · {} · {} 次调用 · {} 次请求 · 参考 {meter} · 轮次 {}",
            index + 1,
            label(turn.kind),
            t.calls,
            t.attempts,
            turn.id
        );
        if billing {
            if let Some(amount) = charge(t) {
                row.push_str(&format!(" · 额度折算 {}", usd(amount)));
            }
        }
        lines.push(row);
        for link in &turn.links {
            lines.push(format!(
                "    协作通道 {} · 消息 {}",
                link.tunnel_id, link.message_id
            ));
        }
    }
    for group in &activity.routes {
        let kind = match group.route {
            AttemptRoute::Primary => "主线路",
            AttemptRoute::Fallback => "备用线路",
            AttemptRoute::ProtocolRetry => "协议重试",
        };
        let mut line = format!(
            "  {kind} · {} · {} 次请求 · {}",
            group.model.as_deref().unwrap_or("未记录请求模型"),
            group.cost.attempts,
            cost(&group.cost, billing)
        );
        for (n, meaning) in [
            (group.extra_attempts, "其中额外请求"),
            (group.skipped, "请求前跳过线路"),
            (group.failed, "失败"),
            (group.timeouts, "超时"),
            (group.truncated, "截断"),
            (group.cancelled, "取消"),
        ] {
            if n > 0 {
                line.push_str(&format!(" · {meaning} {n} 次"));
            }
        }
        lines.push(line);
    }
    if activity.extra.attempts > 0 {
        lines.push(format!(
            "  以上请求中有 {} 次额外尝试 · {}",
            activity.extra.attempts,
            cost(&activity.extra, billing)
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_compare_complete_receipts_and_fully_matched_charges() {
        let before = Summary {
            calls: 1,
            attempts: 1,
            input_tokens: Some(100),
            billing: "matched",
            matched_attempts: 1,
            billed_usd: Some(0.125),
            ..Default::default()
        };
        let mut now = Summary {
            calls: 2,
            attempts: 3,
            input_tokens: Some(450),
            cache_read_tokens: Some(110),
            output_tokens: Some(60),
            billing: "matched",
            matched_attempts: 3,
            billed_usd: Some(0.375),
            ..Default::default()
        };
        let text = changes(&before, &now, true).unwrap();
        for detail in [
            "调用 1 → 2 次",
            "额外请求 0 → 1 次",
            "平均每次输入 100.0 → 150.0 Token",
            "缓存读取 0 → 110 Token",
            "输出 0 → 60 Token",
            "额度折算增加 $0.25",
        ] {
            assert!(text.contains(detail), "{text}");
        }
        assert!(!changes(&before, &now, false).unwrap().contains("额度"));
        assert!(changes(&before, &before, true).is_none());
        assert!(changes(&Summary::default(), &now, true).is_none());
        now.matched_attempts = 2;
        assert!(!changes(&before, &now, true).unwrap().contains("额度"));
        now.matched_attempts = 3;
        now.billing = "partial";
        assert!(!changes(&now, &before, true).unwrap().contains("额度"));
        now.incomplete = true;
        assert!(changes(&before, &now, true).is_none());
    }

    #[test]
    fn known_free_and_unmatched_routes_have_distinct_labels() {
        let mut route = Cost {
            attempts: 1,
            ..Default::default()
        };
        assert!(cost(&route, true).contains("日志匹配 0/1"));
        route.matched_attempts = 1;
        route.billed_usd = Some(0.);
        assert!(cost(&route, true).contains("额度折算 $0.00"));
        assert!(!cost(&route, false).contains("额度"));
        assert_eq!(label("cowork"), "临时协作");
        assert_eq!(label("unknown"), "未记录开工原因");
    }
}
