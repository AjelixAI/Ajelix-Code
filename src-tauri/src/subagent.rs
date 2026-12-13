//! Spawn a subagent for one self-contained task.
//!
//! Why a harness needs this: the parent's context is the scarcest resource in a
//! long session. A focused research question or a scoped implementation can burn
//! tens of thousands of tokens of intermediate steps — file reads, failed greps,
//! reasoning — that the parent never needs to see, only the conclusion. A
//! subagent absorbs that cost in its own context and returns one answer.
//!
//! Two decisions worth stating, because the obvious alternatives are worse here:
//!
//! * **The parent WAITS.** DeepSeek returns a name immediately and delivers a
//!   completion notice later; OMP blocks on `.wait()`. Blocking is simpler and,
//!   more importantly, it is what delegation MEANS: the parent asked a question
//!   because it cannot proceed without the answer. A detached notice would need
//!   an inject path into a live run to be useful, and a notice nobody reads is
//!   just a background job with extra steps — which is what `job_*` already is.
//! * **The child gets a fresh conversation, not the parent's.** Sharing the
//!   transcript is what makes a subagent pointless: it would inherit the context
//!   the parent was trying to protect. The cost is that the prompt must be
//!   self-contained, which is stated in the tool description so the model writes
//!   it that way.
//!
//! The child runs in the SAME project, so it can read and edit real files. It is
//! told which agent it is and that it must not delegate again (depth 1), which
//! keeps the failure mode "a tree of agents nobody can follow" impossible.

use crate::error::error;

/// How deep delegation may go before it is refused.
///
/// One level, matching the SOTA harnesses: a child that spawns children turns a
/// reviewable answer into a tree whose intermediate steps nobody reads. Depth is
/// tracked in the run state, not in a global, so two independent sessions cannot
/// interfere.
/// How deep delegation may go.
///
/// 1 meant a subagent could never delegate, which forced a parent to break work
/// into pieces small enough for one flat layer. 2 allows one level of nesting —
/// enough for "survey this area, and within it investigate these three modules"
/// — while still bounding the fan-out: each level multiplies cost, and a tree
/// deeper than this is unreviewable.
pub const MAX_DEPTH: u8 = 2;

/// State key holding the current delegation depth for a run.
pub const DEPTH_KEY: &str = "SubagentDepth";

/// State key holding the ids of children this run has spawned, so a parent can
/// report them and tests can assert the tree.
pub const CHILDREN_KEY: &str = "SubagentChildren";

pub fn current_depth(state: &ajelix_agent::context::StateBag) -> u8 {
    state.get_cloned::<u8>(DEPTH_KEY).unwrap_or(0)
}

pub fn depth_allows_spawn(depth: u8) -> std::result::Result<(), crate::error::AppError> {
    if depth >= MAX_DEPTH {
        return Err(error(format!(
            "subagents cannot spawn further subagents (already {depth} level(s) deep). Do the \
             work directly instead."
        )));
    }
    Ok(())
}

/// Validate the child's name. The rules exist so a name is safe to use as a
/// label in logs and a key in a registry; loose names collide and become
/// unsearchable.
pub fn validate_name(name: &str) -> std::result::Result<(), crate::error::AppError> {
    if name.is_empty() {
        return Err(error("subagent name cannot be empty"));
    }
    if name.len() > 32 {
        return Err(error("subagent name must be at most 32 characters"));
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap();
    if !first.is_ascii_lowercase() {
        return Err(error("subagent name must start with a lowercase letter"));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(error(
            "subagent name may contain only lowercase letters, digits and hyphens",
        ));
    }
    if name == "lead" {
        return Err(error("\"lead\" is reserved for the root agent"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One level of nesting is allowed; a third level is not.
    ///
    /// Depth 1 meant a subagent could never delegate, so a parent had to flatten
    /// everything into one layer. Depth 2 permits "survey this area, and within
    /// it investigate these three modules" while still bounding fan-out — each
    /// level multiplies cost.
    #[test]
    fn delegation_allows_one_level_of_nesting() {
        assert!(depth_allows_spawn(0).is_ok(), "the root may always delegate");
        assert!(depth_allows_spawn(1).is_ok(), "a subagent may delegate once");
        let err = depth_allows_spawn(2).unwrap_err().to_string();
        assert!(err.contains("cannot spawn further subagents"), "{err}");
        assert!(depth_allows_spawn(MAX_DEPTH).is_err());
    }

    #[test]
    fn names_are_constrained_enough_to_be_useful_as_keys() {
        assert!(validate_name("reviewer").is_ok());
        assert!(validate_name("db-schema-audit").is_ok());
        assert!(validate_name("agent2").is_ok());

        for bad in ["", "Lead", "9lives", "has space", "under_score", "dot.name"] {
            assert!(validate_name(bad).is_err(), "{bad:?} must be rejected");
        }
        assert!(validate_name("lead").is_err(), "lead is reserved");
        assert!(validate_name(&"a".repeat(33)).is_err());
    }

    #[test]
    fn depth_defaults_to_zero_for_a_fresh_run() {
        let bag = ajelix_agent::context::StateBag::default();
        assert_eq!(current_depth(&bag), 0);
    }
}
