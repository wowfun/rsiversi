//! Resolve a prepared action before constructing or publishing a live request.

use rsi_agent_session_protocol::ExecutionCoordinates;
use rsi_agent_turn_protocol::{ApprovalMode, ToolApprovalPolicy};
use rsi_approval_protocol::{ApprovalDecision, ApprovalOutcome};
use rsi_sandbox::SandboxMode;

pub(super) enum Resolution {
    Answer(ApprovalOutcome),
    Ask,
}

fn outcome(answerer: &str, allow: bool, reason: Option<&str>) -> ApprovalOutcome {
    ApprovalOutcome {
        decision: if allow {
            ApprovalDecision::AllowOnce
        } else {
            ApprovalDecision::Deny
        },
        answerer: answerer.into(),
        reason: reason.map(str::to_owned),
    }
}

pub(super) fn resolve(
    policy: ToolApprovalPolicy,
    name: &str,
    digest: &str,
    coordinates: &ExecutionCoordinates,
    sandbox: SandboxMode,
    execution: Option<&rsi_execution::ExecutionReview>,
    within_ceiling: bool,
) -> Resolution {
    if policy.mode == ApprovalMode::Never {
        return Resolution::Answer(outcome(
            "rsi.permission.never",
            false,
            Some("Session approval policy denies calls requiring approval"),
        ));
    }
    if let Some(rule) = policy.rules.into_iter().find(|rule| {
        rule.scope
            .matches(name, digest, coordinates, sandbox, execution)
    }) && (!rule.allow || within_ceiling)
    {
        return Resolution::Answer(outcome(
            "rsi.permission.remember",
            rule.allow,
            (!rule.allow).then_some("Denied by a saved Session rule"),
        ));
    }
    Resolution::Ask
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::{ExecutionLocation, PermissionRule, PermissionScope};

    #[test]
    fn exact_approval_rules_never_expand_the_execution_boundary() {
        let cwd = ExecutionCoordinates::new(ExecutionLocation::Local, "/work").unwrap();
        let mode = SandboxMode::WorkspaceWrite;
        let digest = "a".repeat(64);
        let rule = PermissionRule {
            scope: PermissionScope {
                tool_name: "read_file".into(),
                request_sha256: digest.clone(),
                coordinates: cwd.clone(),
                workspace: None,
                target_revision: None,
                sandbox: mode,
            },
            allow: true,
        };
        let policy = |mode| ToolApprovalPolicy {
            mode,
            rules: vec![rule.clone()],
        };
        let check = |policy, within| match resolve(
            policy,
            "read_file",
            &digest,
            &cwd,
            mode,
            None,
            within,
        ) {
            Resolution::Answer(outcome) => Some(outcome.decision),
            Resolution::Ask => None,
        };
        assert_eq!(
            check(policy(ApprovalMode::Ask), true),
            Some(ApprovalDecision::AllowOnce)
        );
        assert_eq!(
            check(policy(ApprovalMode::Never), true),
            Some(ApprovalDecision::Deny)
        );
        assert_eq!(check(policy(ApprovalMode::Ask), false), None);
        let mut changed = policy(ApprovalMode::Ask);
        changed.rules[0].allow = false;
        assert_eq!(check(changed, true), Some(ApprovalDecision::Deny));
        let other = ExecutionCoordinates::new(ExecutionLocation::Local, "/other").unwrap();
        for (tool, sha, dir, level) in [
            ("read_file", "other", &cwd, mode),
            ("bash", digest.as_str(), &cwd, mode),
            ("read_file", &digest, &other, mode),
            ("read_file", &digest, &cwd, SandboxMode::DangerFullAccess),
        ] {
            assert!(matches!(
                resolve(policy(ApprovalMode::Ask), tool, sha, dir, level, None, true),
                Resolution::Ask
            ));
        }
    }
}
