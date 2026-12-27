use super::{Group, Status, Subscription};
use chrono::{DateTime, Utc};
use reqwest::{redirect::Policy, Client};
use serde_json::Value;
use std::time::Duration;
use tokio::task::JoinSet;

const USAGE: &str = "https://kei-code.com/v1/usage";

fn status(status: Status) -> Group {
    Group {
        status,
        ..Default::default()
    }
}

fn usd(part: &Value, field: &str) -> Option<f64> {
    let amount = part[field].as_f64()?;
    (part["unit"] == "USD" && amount.is_finite() && amount >= 0.).then_some(amount)
}

fn expiry(value: &Value) -> Option<Option<String>> {
    if value.is_null() || value.as_i64() == Some(0) {
        return Some(None);
    }
    let seconds = value.as_i64()?;
    if !(1..=253_402_300_799).contains(&seconds) {
        return None;
    }
    Some(Some(
        DateTime::<Utc>::from_timestamp(seconds, 0)?.to_rfc3339(),
    ))
}

// Read only allowlisted fields. Neither error text nor plan, account, group
// or key names are exposed to the frontend or to a model.
pub(super) fn parse(code: u16, body: &Value) -> Option<Group> {
    match code {
        429 => return Some(status(Status::RateLimited)),
        401 if body["error"]["type"] == "authentication_error"
            && body["error"]["code"] == "invalid_api_key" =>
        {
            return Some(status(Status::Invalid))
        }
        200 if body["unit"] == "USD" => (),
        _ => return None,
    }
    if body["isValid"] == false && body["is_active"] == false {
        return Some(status(match body["invalidMessage"].as_str()? {
            "账号已停用" | "密钥已手动停用" => Status::Disabled,
            "密钥已过期" => Status::Expired,
            _ => return None,
        }));
    }
    if body["object"] != "token_usage_summary"
        || body["isValid"] != true
        || body["is_active"] != true
        || body["status"] != "active"
    {
        return None;
    }
    let quota = &body["quota"];
    let unlimited = quota["unlimited"].as_bool()?;
    if body["unlimitedQuota"].as_bool()? != unlimited {
        return None;
    }
    let mut group = Group {
        status: Status::Active,
        wallet_usd: Some(usd(&body["wallet"], "remaining")?),
        expires_at: expiry(&body["expiresAt"])?,
        ..Group::default()
    };
    // The top-level remaining is capped by the wallet. A subscription may
    // still pay for requests. Only an explicit finite Key cap can run out.
    let remaining = usd(quota, "remaining")?;
    let limit = usd(quota, "limit")?;
    if !unlimited {
        if remaining > limit {
            return None;
        }
        group.key_limit_usd = Some(limit);
        group.key_remaining_usd = Some(remaining);
        if remaining == 0. {
            group.status = Status::Exhausted;
        }
    }
    let sub = &body["subscription"];
    if !sub.is_null() {
        let remaining_usd = usd(sub, "remaining")?;
        let limit_usd = usd(sub, "limit")?;
        if remaining_usd > limit_usd || limit_usd == 0. {
            return None;
        }
        group.subscription = Some(Subscription {
            remaining_usd,
            limit_usd,
            expires_at: expiry(&sub["expires_at"])?,
        });
    }
    Some(group)
}

async fn one(client: Client, key: String) -> Option<Group> {
    let mut response = client.get(USAGE).bearer_auth(key).send().await.ok()?;
    let code = response.status().as_u16();
    if code == 429 {
        return Some(status(Status::RateLimited));
    }
    if !matches!(code, 200 | 401) {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        // The receipt is a fixed-size summary. Discard oversized gateway
        // error pages without buffering them into a task or chat.
        if bytes.len() + chunk.len() > 256 * 1024 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    parse(code, &serde_json::from_slice(&bytes).ok()?)
}

// Bound both fan-out and total dispatch latency. A slow or failed receipt
// never makes a sibling appear exhausted. Dropping JoinSet cancels stragglers.
pub(super) async fn fetch(keys: Vec<String>) -> Vec<Group> {
    let mut groups = vec![status(Status::Unavailable); keys.len()];
    let Ok(client) = Client::builder()
        .https_only(true)
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(4))
        .build()
    else {
        return groups;
    };
    let _ = tokio::time::timeout(Duration::from_secs(6), async {
        let mut queue = keys.into_iter().enumerate();
        let mut pending = JoinSet::new();
        loop {
            while pending.len() < 4 {
                let Some((idx, key)) = queue.next() else {
                    break;
                };
                let client = client.clone();
                pending.spawn(async move { (idx, one(client, key).await) });
            }
            match pending.join_next().await {
                None => break,
                Some(Ok((idx, Some(group)))) => groups[idx] = group,
                _ => (),
            }
        }
    })
    .await;
    groups
}
