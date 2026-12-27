//! A project-local recipe for a verified publication. Indices only refer
//! to this topologically ordered list. No original IDs, names or text.
use super::{category, WorkflowScope};
use crate::harness::{Team, ADMIN_WORKER_LIMIT};
use serde::{Deserialize, Serialize};

// A missing field denotes a legacy or unspecified scope. An explicit bad
// value must never be counted as a valid vote in the unmarked group.
fn present_scope<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<WorkflowScope>, D::Error> {
    WorkflowScope::deserialize(d).map(Some)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WorkflowNode {
    pub category: String,
    pub depends_on: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Workflow {
    pub intents: Vec<String>,
    #[serde(
        default,
        deserialize_with = "present_scope",
        skip_serializing_if = "Option::is_none"
    )]
    pub scope: Option<WorkflowScope>,
    pub nodes: Vec<WorkflowNode>,
}

/// Only user-supplied requirements determine the comparison group. Freeze
/// this on the dispatch, before the model's role descriptions can bias it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowTask {
    pub intents: Vec<String>,
    #[serde(
        default,
        deserialize_with = "present_scope",
        skip_serializing_if = "Option::is_none"
    )]
    pub scope: Option<WorkflowScope>,
}

impl WorkflowTask {
    pub fn new(goal: &str) -> Self {
        Self {
            intents: category::intents(goal),
            scope: WorkflowScope::detect(goal),
        }
    }

    pub fn for_message(message: &str, team: &Team) -> Self {
        let mut task = Self::new(message);
        let text = message
            .trim()
            .trim_end_matches(['。', '!', '.', '！'])
            .to_ascii_lowercase();
        let resume = matches!(
            text.as_str(),
            "继续"
                | "请继续"
                | "接着做"
                | "继续执行"
                | "继续完成上一次未完成的请求"
                | "continue"
                | "resume"
        );
        if !resume
            && !(task.intents == ["general"]
                && task.scope.is_some()
                && (crate::is_context_followup(&text)
                    || text.starts_with("改成")
                    || text.starts_with("改为")))
        {
            return task;
        }
        // Do not inherit a stale opening task after an unbound assignment.
        let previous = team.messages.iter().rev().find(|m| !m.queued);
        let prior = match previous {
            Some(m) if m.source.as_deref() == Some("admin") => m.workflow_task.clone(),
            Some(m) if m.source.as_deref() == Some("user") && m.agent_id.is_none() => {
                Some(Self::new(&m.text))
            }
            None if team.admin.is_none() => Some(Self::new(&team.goal)),
            _ => None,
        };
        if let Some(prior) = prior {
            if resume {
                return prior;
            }
            task.intents = prior.intents;
        }
        task
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkflowGroup {
    #[serde(flatten)]
    pub workflow: Workflow,
    pub adopted: usize,
    pub revise: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<WorkflowMode>,
}

/// Medians over one measured dispatch per distinct team on this graph.
/// A parallel-capable graph can also have fully sequential observations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkflowMode {
    pub mode: String,
    pub adopted: usize,
    pub revise: usize,
    pub median_ms: u64,
    pub median_requests: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub median_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub median_cost_microusd: Option<u64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub preferred: bool,
}

impl Workflow {
    pub(crate) fn from_graph(goal: &str, nodes: Vec<WorkflowNode>) -> Option<Self> {
        if goal.trim().is_empty() {
            return None;
        }
        Self::for_task(WorkflowTask::new(goal), nodes)
    }

    pub(super) fn for_task(task: WorkflowTask, nodes: Vec<WorkflowNode>) -> Option<Self> {
        let mut graph = Self {
            intents: task.intents,
            scope: task.scope,
            nodes,
        };
        graph.normalize().then_some(graph)
    }

    /// Also validate graphs from the local learning index. Unrecognised
    /// metadata must never be forwarded to a controller as a task label.
    pub(super) fn normalize(&mut self) -> bool {
        if !(1..=ADMIN_WORKER_LIMIT).contains(&self.nodes.len())
            || self.intents.is_empty()
            || self.intents.windows(2).any(|pair| pair[0] >= pair[1])
            || self.intents.iter().any(|kind| {
                !category::known(kind) || (kind == "general" && self.intents.len() != 1)
            })
        {
            return false;
        }
        let mut successors = [0u16; ADMIN_WORKER_LIMIT];
        let mut level = [0usize; ADMIN_WORKER_LIMIT];
        for (i, node) in self.nodes.iter().enumerate() {
            if !category::known(&node.category) || node.depends_on.len() > i {
                return false;
            }
            for &parent in &node.depends_on {
                if parent >= i || successors[parent] & (1 << i) != 0 {
                    return false;
                }
                successors[parent] |= 1 << i;
                level[i] = level[i].max(level[parent] + 1);
            }
        }
        // Only one sink, the delivered result. With backwards-only edges,
        // every other node must therefore contribute to that result.
        if successors[..self.nodes.len() - 1].contains(&0) {
            return false;
        }
        let mut best = None;
        Ordering {
            nodes: &self.nodes,
            successors,
            level,
        }
        .visit(&mut Vec::new(), &mut [None; ADMIN_WORKER_LIMIT], &mut best);
        if let Some(order) = best {
            self.nodes = order;
            true
        } else {
            false
        }
    }
}

// Enumerate only ties within one parallel layer. Equal-looking siblings
// may feed different branches, so sorting each layer by name alone loses
// information. Twins with the very same consumers are interchangeable.
struct Ordering<'a> {
    nodes: &'a [WorkflowNode],
    successors: [u16; ADMIN_WORKER_LIMIT],
    level: [usize; ADMIN_WORKER_LIMIT],
}

impl Ordering<'_> {
    fn visit(
        &self,
        path: &mut Vec<WorkflowNode>,
        positions: &mut [Option<usize>; ADMIN_WORKER_LIMIT],
        best: &mut Option<Vec<WorkflowNode>>,
    ) {
        if path.len() == self.nodes.len() {
            if best
                .as_ref()
                .is_none_or(|old| path.as_slice() < old.as_slice())
            {
                *best = Some(path.clone());
            }
            return;
        }
        let mut next = Vec::new();
        for (i, node) in self.nodes.iter().enumerate() {
            if positions[i].is_some() {
                continue;
            }
            let Some(mut parents) = node
                .depends_on
                .iter()
                .map(|&p| positions[p])
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            parents.sort_unstable();
            next.push((
                self.level[i],
                WorkflowNode {
                    category: node.category.clone(),
                    depends_on: parents,
                },
                self.successors[i],
                i,
            ));
        }
        next.sort_unstable();
        for (j, (level, node, consumers, i)) in next.iter().enumerate() {
            if *level != next[0].0 || *node != next[0].1 {
                break;
            }
            if j > 0 && *consumers == next[j - 1].2 {
                continue;
            }
            positions[*i] = Some(path.len());
            path.push(node.clone());
            self.visit(path, positions, best);
            path.pop();
            positions[*i] = None;
        }
    }
}
