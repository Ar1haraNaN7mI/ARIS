//! Long discussions use the same numbered JSONL format as ordinary evidence.
//! The handles are virtual. The owning turn retains the bytes, never a file
//! under the shared workspace, and lends one page set to one read_file call.
use crate::{synthesis, tunnel::sources};
use anyhow::{ensure, Result};
use aris_tools::{ToolCall, ToolContext};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, fmt::Write, future::Future, path::Path, sync::Arc};

#[derive(Default)]
pub(crate) struct Pages(HashMap<String, Arc<str>>);

tokio::task_local! {
    static CURRENT: (String, Arc<str>);
}

fn handle(ctx: &ToolContext, path: &str) -> Option<String> {
    let path = Path::new(path);
    let path = path
        .strip_prefix(&ctx.cwd)
        .unwrap_or(path)
        .to_str()?
        .replace('\\', "/");
    let path = path.trim_start_matches("./");
    let leaf = path.rsplit('/').next()?;
    (path.starts_with(".aris/evidence/")
        && leaf.starts_with("discussion-")
        && leaf.ends_with(".jsonl"))
    .then(|| path.to_owned())
}

impl Pages {
    pub(crate) fn index(&mut self, session: &str, text: &str) -> Result<serde_json::Value> {
        let scope = Sha256::digest(sources::page_scope(session));
        let path = format!(
            ".aris/evidence/{scope:x}/discussion-{}.jsonl",
            uuid::Uuid::new_v4()
        );
        let (parts, count) = synthesis::context_parts(text)?;
        self.0.insert(path.clone(), parts.into());
        Ok(synthesis::context_reference(&path, text, count))
    }

    pub(crate) async fn dispatch<F: Future>(
        &self,
        call: &ToolCall,
        ctx: &ToolContext,
        execute: F,
    ) -> F::Output {
        if call.name == "read_file"
            && sources::is_lookup(&ctx.agent_id, &call.name, &call.arguments)
        {
            if let Some(key) = call.arguments["path"]
                .as_str()
                .and_then(|path| handle(ctx, path))
            {
                if let Some(parts) = self.0.get(&key) {
                    return CURRENT.scope((key, parts.clone()), execute).await;
                }
            }
        }
        execute.await
    }
}

pub(crate) fn read(
    ctx: &ToolContext,
    path: &str,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Option<Result<String>> {
    let key = handle(ctx, path)?;
    // A missing or expired handle must not fall back to a same-named disk file.
    Some(
        CURRENT
            .try_with(|(active, parts)| {
                ensure!(active == &key, "请在原角色当前轮读取协商分页。");
                let start = offset.unwrap_or(1).max(1);
                let mut result = String::new();
                for (index, line) in parts
                    .lines()
                    .enumerate()
                    .skip(start - 1)
                    .take(limit.unwrap_or(400).max(1))
                {
                    writeln!(result, "{:>6}|{line}", index + 1)?;
                }
                ensure!(!result.is_empty(), "超出协商正文分页范围。");
                Ok(result)
            })
            .unwrap_or_else(|_| anyhow::bail!("该协商分页已失效，请在原角色重新查阅协商。")),
    )
}
