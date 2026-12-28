//! A proposal follow-up can inspect one review and the associated draft.
//! Unlike an ordinary worker it cannot republish files or edit official notes.
use super::proposal_followup::Policy;
use crate::project_memory::{PROPOSE, SEARCH};
use serde_json::Value;

pub(crate) struct ProposalTools {
    policy: Policy,
    notice: Option<usize>,
    draft: Option<usize>,
    submitted: bool,
}

impl ProposalTools {
    pub(crate) fn new(policy: Policy) -> Self {
        Self {
            policy,
            notice: None,
            draft: None,
            submitted: false,
        }
    }

    pub(crate) fn visible(&self, name: &str) -> bool {
        matches!(name, SEARCH | "agent_tunnel") || (name == PROPOSE && self.policy.revise)
    }

    fn matches_draft(&self, data: &Value) -> bool {
        data["id"] == self.policy.id
            && data["proposal_id"] == self.policy.proposal_id
            && data["version"].as_u64() == Some(self.policy.version)
    }

    pub(crate) fn allows(&self, name: &str, args: &Value, step: usize) -> bool {
        // A targeted follow-up may neither enumerate peer drafts nor move the original.
        if args.get("branch").is_some() {
            return false;
        }
        match name {
            "agent_tunnel" => {
                args["action"] == "read" && args["tunnel_id"] == self.policy.tunnel_id
            }
            SEARCH => {
                self.matches_draft(args)
                    || ["id", "proposal_id", "version"]
                        .iter()
                        .all(|key| args.get(*key).is_none())
            }
            PROPOSE => {
                self.policy.revise
                    && !self.submitted
                    && self.notice.is_some_and(|s| s < step)
                    && self.draft.is_some_and(|s| s < step)
                    && self.matches_draft(args)
                    && args["updated_at"] == self.policy.stamp
                    && args.get("tunnel_id").is_none()
                    && args.get("message_id").is_none()
                    && args["content"]
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty())
            }
            _ => false,
        }
    }

    // A write batched alongside the original reads cannot be a response
    // to them. Only accept receipts completed in earlier model steps.
    pub(crate) fn observe(&mut self, name: &str, args: &Value, content: &str, step: usize) {
        if !self.allows(name, args, step) {
            return;
        }
        let Ok(row) = serde_json::from_str::<Value>(content) else {
            return;
        };
        match name {
            "agent_tunnel" if row["blocking"] == false => {
                let Some([channel]) = row["tunnels"].as_array().map(Vec::as_slice) else {
                    return;
                };
                if channel["id"] == self.policy.tunnel_id
                    && channel["messages"].as_array().is_some_and(|messages| {
                        messages.iter().any(|m| {
                            m["id"] == self.policy.message_id
                                && m["kind"] == "notice"
                                && m["data"]["type"] == "aris.proposal_review"
                                && self.matches_draft(&m["data"])
                        })
                    })
                {
                    self.notice.get_or_insert(step);
                }
            }
            SEARCH
                if self.matches_draft(args)
                    && self.matches_draft(&row["proposal"])
                    && row["proposal"]["status"] == "pending_user_review" =>
            {
                self.draft.get_or_insert(step);
            }
            PROPOSE => self.submitted = true,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scoped_revision_needs_both_receipts_and_a_later_model_step() {
        let mut tools = ProposalTools::new(Policy {
            id: "note".into(),
            proposal_id: "draft".into(),
            version: 2,
            stamp: "official".into(),
            tunnel_id: "peer".into(),
            message_id: "request".into(),
            revise: true,
        });
        let data = json!({"id":"note","proposal_id":"draft","version":2,"type":"aris.proposal_review","status":"pending_user_review"});
        let read = json!({"action":"read","tunnel_id":"peer"});
        let mut write = json!({"id":"note","proposal_id":"draft","version":2,"updated_at":"official","content":"revision"});
        assert!(!tools.allows(SEARCH, &json!({"query":"","branch":"other"}), 1));
        for name in [
            "write_file",
            "project_memory_save",
            "shell",
            "agent_message",
            "mcp_batch",
        ] {
            assert!(!tools.visible(name) && !tools.allows(name, &write, 2));
        }
        assert!(!tools.allows(
            "agent_tunnel",
            &json!({"action":"read","tunnel_id":"other"}),
            0
        ));
        assert!(!tools.allows(
            "agent_tunnel",
            &json!({"action":"ask","tunnel_id":"peer"}),
            0
        ));
        assert!(!tools.allows(
            SEARCH,
            &json!({"id":"note","proposal_id":"other","version":2}),
            0
        ));
        tools.observe(SEARCH, &data, &json!({"proposal":data}).to_string(), 0);
        let notice = |id: &str| {
            json!({"blocking":false,"tunnels":[{"id":"peer","messages":[{"kind":"notice","id":id,"data":data}]}]}).to_string()
        };
        tools.observe("agent_tunnel", &read, &notice("unrelated"), 0);
        assert!(!tools.allows(PROPOSE, &write, 1));
        tools.observe("agent_tunnel", &read, &notice("request"), 1);
        assert!(!tools.allows(PROPOSE, &write, 1));
        assert!(tools.allows(PROPOSE, &write, 2));
        tools.policy.revise = false;
        assert!(!tools.visible(PROPOSE) && !tools.allows(PROPOSE, &write, 2));
        tools.policy.revise = true;
        write["updated_at"] = json!("draft-stamp");
        assert!(!tools.allows(PROPOSE, &write, 2));
        write["updated_at"] = json!("official");
        tools.observe(PROPOSE, &write, "{}", 2);
        assert!(!tools.allows(PROPOSE, &write, 3));
    }
}
