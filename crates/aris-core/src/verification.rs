//! Deterministic goal verification for durable task completion.
//!
//! Verification criteria are intentionally declarative so a supervisor can
//! replay the result without invoking the model or bypassing tool policy.
//! Supported forms are:
//! `local_artifact:path`, `file_exists:path`, `dir_exists:path`, `contains:path::text`,
//! `not_contains:path::text`, `session_contains:text`, and
//! `assistant_contains:text` and `command_passed:exact shell command`. Command
//! criteria use native shell receipts in the latest turn after workspace edits.

use crate::Session;
use aris_protocol::GoalSpec;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Seek};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

pub(crate) const LOCAL_ARTIFACT: &str = "local_artifact:";

#[derive(Debug, PartialEq)]
struct FileVersion {
    digest: String,
    modified: Option<SystemTime>,
}

/// Captured before a turn can change the workspace. A new attempt must
/// update its output even when a previous attempt left a valid partial report.
#[derive(Default)]
pub(crate) struct LocalOutputs {
    before: BTreeMap<String, Option<FileVersion>>,
}

impl LocalOutputs {
    pub(crate) fn capture(root: &Path, goal: Option<&GoalSpec>) -> Self {
        let before = goal
            .into_iter()
            .flat_map(|g| &g.verification)
            .filter_map(|criterion| criterion.trim().strip_prefix(LOCAL_ARTIFACT))
            .map(|path| (path.to_string(), local_version(root, path, false).ok()))
            .collect();
        Self { before }
    }

    pub(crate) fn paths(&self) -> impl Iterator<Item = &String> {
        self.before.keys()
    }

    pub(crate) fn checks(&self, root: &Path) -> Vec<VerificationCheck> {
        self.paths().map(|path| self.check(root, path)).collect()
    }

    pub(crate) fn check(&self, root: &Path, path: &str) -> VerificationCheck {
        let observed = local_version(root, path, true).and_then(|version| {
            anyhow::ensure!(
                self.before.get(path).and_then(Option::as_ref) != Some(&version),
                "file still matches the copy present before this turn"
            );
            Ok(format!("Read local file, SHA-256 {}", version.digest))
        });
        VerificationCheck {
            criterion: format!("{LOCAL_ARTIFACT}{path}"),
            passed: observed.is_ok(),
            detail: observed.unwrap_or_else(|e| format!("{e:#}")),
        }
    }
}

fn local_version(root: &Path, path: &str, validate: bool) -> anyhow::Result<FileVersion> {
    use anyhow::{ensure, Context};
    use sha2::{Digest, Sha256};
    let resolved = resolve_relative(root, path)
        .map_err(anyhow::Error::msg)?
        .canonicalize()
        .with_context(|| format!("Could not locate local workspace file {path}"))?;
    ensure!(
        resolved.starts_with(root.canonicalize()?) && resolved.is_file(),
        "Expected a regular file inside the workspace"
    );
    let mut file = File::open(&resolved)?;
    let meta = file.metadata()?;
    if validate {
        ensure!(meta.len() > 0, "Local output is empty");
        if Path::new(path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            serde_json::from_reader::<_, serde::de::IgnoredAny>(BufReader::new(&file))
                .context("Local output contains invalid JSON")?;
            file.rewind()?;
        }
    }
    let mut hash = Sha256::new();
    let bytes = std::io::copy(&mut file, &mut hash)?;
    let modified = meta.modified().ok();
    ensure!(
        bytes == meta.len() && modified == file.metadata()?.modified().ok(),
        "File changed during local readback"
    );
    Ok(FileVersion {
        digest: format!("{:x}", hash.finalize()),
        modified,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct VerificationCheck {
    pub criterion: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerificationReport {
    pub passed: bool,
    pub checks: Vec<VerificationCheck>,
}

impl VerificationReport {
    pub fn skipped() -> Self {
        Self {
            passed: true,
            checks: Vec::new(),
        }
    }
}

pub fn verify_goal(
    workspace_root: &Path,
    goal: &GoalSpec,
    session: &Session,
) -> VerificationReport {
    verify_goal_with_outputs(workspace_root, goal, session, &LocalOutputs::default())
}

pub(crate) fn verify_goal_with_outputs(
    workspace_root: &Path,
    goal: &GoalSpec,
    session: &Session,
    outputs: &LocalOutputs,
) -> VerificationReport {
    let criteria: Vec<String> = goal
        .verification
        .iter()
        .map(|criterion| criterion.trim())
        .filter(|criterion| !criterion.is_empty())
        .map(str::to_string)
        .collect();
    if criteria.is_empty() {
        return VerificationReport::skipped();
    }

    let transcript = session.transcript_lines().join("\n");
    let mut checks = crate::coding_checks::checks(&criteria, session).into_iter();
    let mut results = Vec::with_capacity(criteria.len());
    for criterion in criteria {
        if criterion.starts_with(crate::coding_checks::PREFIX) {
            results.extend(checks.next());
        } else if let Some(path) = criterion.strip_prefix(LOCAL_ARTIFACT) {
            results.push(outputs.check(workspace_root, path));
        } else {
            results.push(evaluate_criterion(workspace_root, &transcript, &criterion));
        }
    }
    let passed = results.iter().all(|check| check.passed);
    VerificationReport {
        passed,
        checks: results,
    }
}

fn evaluate_criterion(
    workspace_root: &Path,
    transcript: &str,
    criterion: &str,
) -> VerificationCheck {
    let (passed, detail) = if let Some(path) = criterion.strip_prefix("file_exists:") {
        match resolve_relative(workspace_root, path) {
            Ok(path) => (path.is_file(), format!("file {}", path.display())),
            Err(err) => (false, err),
        }
    } else if let Some(path) = criterion.strip_prefix("dir_exists:") {
        match resolve_relative(workspace_root, path) {
            Ok(path) => (path.is_dir(), format!("directory {}", path.display())),
            Err(err) => (false, err),
        }
    } else if let Some(spec) = criterion.strip_prefix("contains:") {
        match split_path_text(spec).and_then(|(path, text)| {
            Ok((resolve_relative(workspace_root, path)?, text.to_string()))
        }) {
            Ok((path, text)) => match std::fs::read_to_string(&path) {
                Ok(content) => (
                    content.contains(&text),
                    format!("{} contains requested text", path.display()),
                ),
                Err(err) => (false, format!("read {}: {err}", path.display())),
            },
            Err(err) => (false, err),
        }
    } else if let Some(spec) = criterion.strip_prefix("not_contains:") {
        match split_path_text(spec).and_then(|(path, text)| {
            Ok((resolve_relative(workspace_root, path)?, text.to_string()))
        }) {
            Ok((path, text)) => match std::fs::read_to_string(&path) {
                Ok(content) => (
                    !content.contains(&text),
                    format!("{} does not contain requested text", path.display()),
                ),
                Err(err) => (false, format!("read {}: {err}", path.display())),
            },
            Err(err) => (false, err),
        }
    } else if let Some(text) = criterion.strip_prefix("session_contains:") {
        (
            transcript.contains(text),
            "session transcript contains requested text".into(),
        )
    } else if let Some(text) = criterion.strip_prefix("assistant_contains:") {
        let assistant_text = transcript
            .lines()
            .filter(|line| line.starts_with("Assistant: "))
            .collect::<Vec<_>>()
            .join("\n");
        (
            assistant_text.contains(text),
            "assistant transcript contains requested text".into(),
        )
    } else {
        (
            false,
            "unknown verification syntax; use local_artifact:, file_exists:, dir_exists:, contains:, not_contains:, session_contains:, assistant_contains:, or command_passed:".into(),
        )
    };

    VerificationCheck {
        criterion: criterion.to_string(),
        passed,
        detail,
    }
}

fn split_path_text(spec: &str) -> Result<(&str, &str), String> {
    let Some((path, text)) = spec.split_once("::") else {
        return Err("expected `path::text`".into());
    };
    if path.trim().is_empty() {
        return Err("verification path must not be empty".into());
    }
    Ok((path.trim(), text))
}

pub(crate) fn resolve_relative(workspace_root: &Path, raw: &str) -> Result<PathBuf, String> {
    let relative = Path::new(raw.trim());
    if relative.as_os_str().is_empty() {
        return Err("verification path must not be empty".into());
    }
    if relative.is_absolute()
        || relative.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err("verification paths must be relative to the workspace".into());
    }
    Ok(workspace_root.join(relative))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aris_protocol::GoalSpec;
    use std::fs;
    use uuid::Uuid;

    #[test]
    fn local_outputs_require_fresh_readable_files_and_valid_json() {
        let root = std::env::temp_dir().join(format!("aris-outputs-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let output = root.join("result.json");
        let mut goal = GoalSpec::new("deliver a local report");
        goal.verification = vec!["local_artifact:result.json".into()];
        fs::write(&output, r#"{"old":true}"#).unwrap();
        let outputs = LocalOutputs::capture(&root, Some(&goal));
        let check = || outputs.checks(&root).pop().unwrap();
        assert!(check().detail.contains("before this turn"));
        fs::write(&output, []).unwrap();
        assert!(check().detail.contains("empty"));
        fs::write(&output, "unfinished {").unwrap();
        assert!(check().detail.contains("invalid JSON"));
        fs::remove_file(&output).unwrap();
        assert!(!check().passed);
        fs::create_dir(&output).unwrap();
        assert!(!check().passed);
        fs::remove_dir(&output).unwrap();
        fs::write(&output, r#"{"published":true}"#).unwrap();
        assert!(check().passed);
        assert!(verify_goal_with_outputs(&root, &goal, &Session::new(), &outputs).passed);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn verifies_files_and_transcript_without_running_commands() {
        let root = std::env::temp_dir().join(format!("aris-verify-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).expect("root");
        fs::write(root.join("result.txt"), "done: yes\n").expect("file");
        let mut goal = GoalSpec::new("verify");
        goal.verification = vec![
            "file_exists:result.txt".into(),
            "contains:result.txt::done: yes".into(),
            "assistant_contains:done".into(),
        ];
        let mut session = Session::new();
        session.append(crate::session::SessionEvent::AssistantMessage {
            provider_items: None,
            replay_route: None,
            id: Uuid::new_v4().to_string(),
            text: "done".into(),
            reasoning: None,
            at: chrono::Utc::now(),
        });
        let report = verify_goal(&root, &goal, &session);
        assert!(report.passed, "{report:?}");
        assert_eq!(report.checks.len(), 3);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_unsafe_and_unknown_criteria() {
        let root = std::env::temp_dir();
        let mut goal = GoalSpec::new("verify");
        goal.verification = vec!["file_exists:../secret".into(), "run:echo nope".into()];
        let report = verify_goal(&root, &goal, &Session::new());
        assert!(!report.passed);
        assert_eq!(report.checks.len(), 2);
    }
}
