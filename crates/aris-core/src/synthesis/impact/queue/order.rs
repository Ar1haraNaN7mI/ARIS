//! Only dependencies derived from publications in the confirmed selection.
//! Preserve the original queue order and stable indices for accounting.
use super::Item;
use anyhow::{ensure, Context, Result};
use std::collections::HashMap;

pub(super) struct SourceOrder {
    parents: Vec<Vec<usize>>,
    sequence: Vec<usize>,
}

impl SourceOrder {
    pub(super) fn new(items: &[Item]) -> Result<Self> {
        let mut selected = HashMap::new();
        for (i, item) in items.iter().enumerate().filter(|(_, item)| item.selected) {
            ensure!(
                selected.insert(&item.team_id, i).is_none(),
                "更新队列中存在重复团队"
            );
        }
        let mut parents = vec![vec![]; items.len()];
        let mut children = vec![vec![]; items.len()];
        let mut remaining = vec![0; items.len()];
        let mut sequence = vec![];
        for (i, item) in items.iter().enumerate().filter(|(_, item)| item.selected) {
            for id in &item.after_teams {
                let &j = selected.get(id).context("来源团队选择已变化，请重新预估")?;
                parents[i].push(j);
                children[j].push(i);
                remaining[i] += 1;
            }
            if remaining[i] == 0 {
                sequence.push(i);
            }
        }
        let mut pos = 0;
        while pos < sequence.len() {
            let done = sequence[pos];
            pos += 1;
            for &i in &children[done] {
                remaining[i] -= 1;
                if remaining[i] == 0 {
                    sequence.push(i);
                }
            }
        }
        ensure!(
            sequence.len() == selected.len(),
            "所选团队互相沿用了对方的成果，请先单独复核其中一个团队，再更新其余团队"
        );
        Ok(Self { parents, sequence })
    }

    pub(super) fn waiting(&self, items: &[Item], i: usize) -> bool {
        self.parents[i]
            .iter()
            .any(|&j| items[j].status != "completed")
    }

    pub(super) fn skip_blocked(&self, items: &mut [Item]) {
        for &i in &self.sequence {
            if items[i].status != "pending" {
                continue;
            }
            if self.parents[i].iter().any(|&j| {
                !matches!(
                    items[j].status.as_str(),
                    "completed" | "pending" | "running"
                )
            }) {
                items[i].status = "skipped".into();
                items[i].message = "来源团队未完成更新，请先核对上游交付再继续".into();
            }
        }
    }
}
