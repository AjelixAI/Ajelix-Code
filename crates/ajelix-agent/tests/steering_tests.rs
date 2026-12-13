//! Steering must reach the MODEL, not just the queue.
//!
//! The bug this guards against shipped once: a queued message was appended to
//! the caller's collected output, so it looked like the child had said it. The
//! child never saw it, and the parent got a transcript containing its own words.

use ajelix_agent::context::AgentRunContext;
use ajelix_agent::injection::{SteeringQueue, STEERING_QUEUE_KEY};

/// The loop reads the queue from the RUN STATE, so a queue the caller holds must
/// be the same one the context exposes.
#[test]
fn the_run_state_exposes_the_callers_queue() {
    let mut context = AgentRunContext::default();
    let queue = SteeringQueue::new();
    context.state.set(STEERING_QUEUE_KEY, queue.clone());

    queue.push("focus on the auth module");
    let drained = context.drain_steering();
    assert_eq!(drained, vec!["focus on the auth module".to_owned()]);
}

/// A context with no queue must not panic or invent messages.
#[test]
fn a_run_without_a_queue_drains_nothing() {
    let mut context = AgentRunContext::default();
    assert!(context.drain_steering().is_empty());
}

/// Draining is exactly-once ACROSS the context: the loop calls this every turn,
/// and replaying a message would make the model answer the same thing twice.
#[test]
fn the_loop_cannot_read_the_same_message_twice() {
    let mut context = AgentRunContext::default();
    let queue = SteeringQueue::new();
    context.state.set(STEERING_QUEUE_KEY, queue.clone());
    queue.push("only once");

    assert_eq!(context.drain_steering().len(), 1);
    assert!(context.drain_steering().is_empty());
    assert!(queue.is_empty());
}

/// Tool contexts are CLONES of the run context, so a clone that copied the vec
/// would silently drop every steering message. This is the failure mode that
/// makes steering look like it works while doing nothing.
#[test]
fn a_cloned_context_still_reaches_the_same_queue() {
    let mut context = AgentRunContext::default();
    let queue = SteeringQueue::new();
    context.state.set(STEERING_QUEUE_KEY, queue.clone());

    let mut cloned = context.clone();
    queue.push("delivered through the clone");
    assert_eq!(cloned.drain_steering(), vec!["delivered through the clone".to_owned()]);
}
