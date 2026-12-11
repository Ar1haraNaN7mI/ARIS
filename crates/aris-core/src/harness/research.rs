use super::{Team, TeamAgent, TeamMessage};
use aris_skill::scientific_workflow::matches;
use serde_json::Value;
use std::collections::HashSet;

fn scientific_data(value: &Value) -> bool {
    match value {
        Value::String(s) => matches(s),
        Value::Array(items) => items.iter().any(scientific_data),
        Value::Object(items) => items
            .iter()
            .any(|(k, v)| scientific_field(k) || scientific_data(v)),
        _ => false,
    }
}

fn scientific_field(name: &str) -> bool {
    let mut words = String::with_capacity(name.len());
    let mut after_lowercase = false;
    for c in name.chars() {
        if c.is_ascii_uppercase() && after_lowercase {
            words.push(' ');
        }
        words.push(if c == '_' { ' ' } else { c });
        after_lowercase = c.is_ascii_lowercase();
    }
    matches(&words)
}

impl Team {
    pub fn scientific_goal(&self) -> bool {
        matches(&self.goal)
            || matches(&self.name)
            || self
                .commission(None)
                .is_some_and(|m| m.scientific_workflow || matches(&m.text))
    }

    fn commission(&self, agent_id: Option<&str>) -> Option<&TeamMessage> {
        self.messages.iter().rev().find(|m| {
            !m.queued
                && m.agent_id.as_deref().is_none_or(|id| Some(id) == agent_id)
                && (m.scientific_workflow
                    || matches(&m.text)
                    || !crate::is_context_followup(&m.text))
        })
    }

    /// Count only instructions actually released to the lane. A short continuation
    /// inherits the preceding assignment, including its controller's research scope.
    fn scientific_assignment(&self, role: &TeamAgent) -> bool {
        if [&role.name, &role.role, &role.prompt]
            .into_iter()
            .any(|s| matches(s))
        {
            return true;
        }
        self.commission(Some(&role.id))
            .is_some_and(|m| m.scientific_workflow || matches(&m.text))
    }

    /// Inspect actual task and exchange fields, not the worker brief's tool
    /// instructions or list of available peers. This runs on the same team
    /// snapshot used to project the inbox for the next model request.
    pub(crate) fn research_for_worker(&self, agent_id: &str) -> bool {
        if self.scientific_goal() {
            return true;
        }
        let Some(role) = self.agents.iter().find(|a| a.id == agent_id) else {
            return false;
        };
        let assigned = |id: &str| {
            self.agents
                .iter()
                .find(|a| a.id == id)
                .is_some_and(|a| self.scientific_assignment(a))
        };
        let mut pending = vec![role];
        let mut seen = HashSet::new();
        while let Some(agent) = pending.pop() {
            if !seen.insert(&agent.id) {
                continue;
            }
            let commission = self
                .commission(Some(&agent.id))
                .and_then(|m| chrono::DateTime::parse_from_rfc3339(&m.at).ok());
            let current = |at: &str| {
                commission.is_none_or(|start| {
                    chrono::DateTime::parse_from_rfc3339(at).map_or(true, |at| at >= start)
                })
            };
            if self.scientific_assignment(agent)
                || (agent.id != agent_id && matches(&agent.output))
                || self.handoffs.iter().any(|h| {
                    (h.from == agent.id || h.to == agent.id)
                        && current(&h.at)
                        && (matches(&h.instruction) || matches(&h.summary) || assigned(&h.from))
                })
            {
                return true;
            }
            if self
                .tunnels
                .iter()
                .filter(|t| t.participants.contains(&agent.id))
                .any(|t| {
                    (t.status == "open" || current(&t.updated_at))
                        && (matches(&t.topic)
                            || t.decision.as_ref().is_some_and(|d| matches(&d.text))
                            || t.messages.iter().any(|m| {
                                m.scientific_workflow
                                    || matches(&m.text)
                                    || m.data.as_ref().is_some_and(scientific_data)
                                    || assigned(&m.from)
                            }))
                })
            {
                return true;
            }
            // A downstream owner consumes these source lanes' deliveries.
            pending.extend(
                self.agents
                    .iter()
                    .filter(|a| agent.depends_on.contains(&a.id)),
            );
        }
        false
    }
}
