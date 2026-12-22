//! Live control of a running subagent.
//!
//! The problem this solves: delegation that is fire-and-wait is a guess. A child
//! that misreads the task burns its whole budget before the parent finds out, and
//! the only remedy is to re-run it from scratch. SOTA harnesses let the parent
//! steer a child mid-flight, list what is running, and wait on a specific one.
//!
//! How steering works here: the child's loop already checks `SteeringStop`
//! between iterations, which is the correct hook — it is a whole-iteration
//! boundary, so nothing is cut off mid-tool-call. That bool says only "stop", so
//! this registry carries the actual message and the loop drains it. A BOOL plus a
//! QUEUE, rather than a queue alone, because the loop must not pay a lock on
//! every token: the atomic is the fast path and the queue is read only when the
//! atomic says something is waiting.
//!
//! Delivery is at iteration boundaries, not mid-stream. Injecting into a
//! partially-streamed assistant turn would corrupt the transcript with a message
//! the model never had a chance to answer.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Control handle shared with the child's run.
///
/// `interrupt` is separate from the cancellation token: cancellation throws the
/// work away, while an interrupt asks the child to stop what it is doing and
/// report. A parent usually wants the latter.
pub struct AgentControl {
    pub name: String,
    pub chat_id: String,
    /// Chat that spawned this agent (the manager), for sidebar nesting.
    pub parent_chat_id: String,
    messages: Mutex<Vec<String>>,
    pending: AtomicBool,
    interrupt: AtomicBool,
    started: Instant,
    done: AtomicBool,
}

impl AgentControl {
    pub fn new(name: impl Into<String>, chat_id: impl Into<String>) -> Arc<Self> {
        Self::with_parent(name, chat_id, "")
    }

    pub fn with_parent(
        name: impl Into<String>,
        chat_id: impl Into<String>,
        parent_chat_id: impl Into<String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            chat_id: chat_id.into(),
            parent_chat_id: parent_chat_id.into(),
            messages: Mutex::new(Vec::new()),
            pending: AtomicBool::new(false),
            interrupt: AtomicBool::new(false),
            started: Instant::now(),
            done: AtomicBool::new(false),
        })
    }

    /// Queue a message for the child. Returns false if the child already
    /// finished, so the caller can say so instead of queueing into the void.
    pub fn send(&self, message: impl Into<String>) -> bool {
        if self.done.load(Ordering::Acquire) {
            return false;
        }
        let text = message.into();
        if text.trim().is_empty() {
            return false;
        }
        if let Ok(mut messages) = self.messages.lock() {
            messages.push(text);
            // Release AFTER the push, so the loop never sees the flag and then
            // finds an empty queue.
            self.pending.store(true, Ordering::Release);
            return true;
        }
        false
    }

    /// Take everything queued. Called by the child's loop at an iteration
    /// boundary, which clears the flag under the same lock.
    pub fn drain(&self) -> Vec<String> {
        if !self.pending.load(Ordering::Acquire) {
            return Vec::new();
        }
        match self.messages.lock() {
            Ok(mut messages) => {
                self.pending.store(false, Ordering::Release);
                std::mem::take(&mut *messages)
            }
            Err(_) => Vec::new(),
        }
    }

    pub fn request_interrupt(&self) {
        self.interrupt.store(true, Ordering::Release);
    }

    pub fn interrupt_requested(&self) -> bool {
        self.interrupt.load(Ordering::Acquire)
    }

    pub fn mark_done(&self) {
        self.done.store(true, Ordering::Release);
    }

    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    pub fn status(&self) -> &'static str {
        if self.is_done() {
            "finished"
        } else if self.interrupt_requested() {
            "interrupting"
        } else {
            "running"
        }
    }
}

/// One line per live agent, for `list_agents`.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentView {
    pub name: String,
    pub chat_id: String,
    /// The chat that spawned this agent, so the UI nests it under that session
    /// instead of listing it as a sibling.
    pub parent_chat_id: String,
    pub status: String,
    pub elapsed_secs: f64,
    pub pending_messages: usize,
}

/// Name-addressed registry of running agents.
///
/// Names, not handles: the model must be able to refer to an agent it spawned
/// several turns ago, and an opaque handle is something it would have to store
/// in its own context — which is the thing delegation exists to protect.
#[derive(Default, Clone)]
pub struct AgentRegistry {
    agents: Arc<Mutex<HashMap<String, Arc<AgentControl>>>>,
}

impl AgentRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a new agent, refusing a duplicate live name so two children
    /// cannot silently share one address.
    pub fn register(&self, control: Arc<AgentControl>) -> Result<(), String> {
        let mut agents = self.agents.lock().map_err(|_| "registry poisoned")?;
        if let Some(existing) = agents.get(&control.name) {
            if !existing.is_done() {
                return Err(format!(
                    "an agent named `{}` is already running; wait for it or use another name",
                    control.name
                ));
            }
        }
        agents.insert(control.name.clone(), control);
        Ok(())
    }

    /// Atomically allocate an unused live name derived from `base_name` (e.g.
    /// `worker`, `worker-2`, `worker-3`) and register a new [`AgentControl`],
    /// so parallel subagents sharing a generic name never collide or fail.
    pub fn register_unique(
        &self,
        base_name: &str,
        chat_id: impl Into<String>,
        parent_chat_id: impl Into<String>,
    ) -> Result<Arc<AgentControl>, String> {
        let mut agents = self.agents.lock().map_err(|_| "registry poisoned")?;
        let is_live = |candidate: &str, map: &HashMap<String, Arc<AgentControl>>| -> bool {
            map.get(candidate).is_some_and(|existing| !existing.is_done())
        };
        let chosen = if !is_live(base_name, &agents) {
            base_name.to_owned()
        } else {
            let mut n = 2usize;
            loop {
                let suffix = format!("-{n}");
                let max_stem = 32usize.saturating_sub(suffix.len()).max(1);
                let mut stem: String = base_name.chars().take(max_stem).collect();
                while stem.ends_with('-') && stem.len() > 1 {
                    stem.pop();
                }
                let candidate = format!("{stem}{suffix}");
                if !is_live(&candidate, &agents) || n >= 999 {
                    break candidate;
                }
                n += 1;
            }
        };
        let control = AgentControl::with_parent(chosen.clone(), chat_id, parent_chat_id);
        agents.insert(chosen, control.clone());
        Ok(control)
    }

    pub fn get(&self, name: &str) -> Option<Arc<AgentControl>> {
        self.agents
            .lock()
            .ok()
            .and_then(|agents| agents.get(name).cloned())
    }

    pub fn list(&self) -> Vec<AgentView> {
        let Ok(agents) = self.agents.lock() else {
            return Vec::new();
        };
        agents
            .values()
            .map(|control| AgentView {
                name: control.name.clone(),
                chat_id: control.chat_id.clone(),
                parent_chat_id: control.parent_chat_id.clone(),
                status: control.status().to_owned(),
                elapsed_secs: control.elapsed().as_secs_f64(),
                pending_messages: control
                    .messages
                    .lock()
                    .map(|messages| messages.len())
                    .unwrap_or(0),
            })
            .collect()
    }

    /// Drop finished agents so a long session does not accumulate them.
    pub fn prune(&self) {
        if let Ok(mut agents) = self.agents.lock() {
            agents.retain(|_, control| !control.is_done());
        }
    }

    /// Drop finished agents AND any subagent whose parent chat no longer has an
    /// active run (defense against panics, cancelled futures, or dropped tasks
    /// leaving a phantom "running" spinner in the sidebar).
    pub fn prune_orphans<F>(&self, is_run_alive: F)
    where
        F: Fn(&str) -> bool,
    {
        if let Ok(mut agents) = self.agents.lock() {
            agents.retain(|_, control| {
                if control.is_done() {
                    return false;
                }
                if !control.parent_chat_id.is_empty()
                    && !is_run_alive(&control.chat_id)
                    && !is_run_alive(&control.parent_chat_id)
                {
                    control.mark_done();
                    return false;
                }
                true
            });
        }
    }

    /// Mark every registered subagent finished (used during shutdown).
    pub fn mark_all_done(&self) {
        if let Ok(mut agents) = self.agents.lock() {
            for control in agents.values() {
                control.mark_done();
            }
            agents.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_queued_message_is_delivered_once() {
        let control = AgentControl::new("audit", "chat-1");
        assert!(control.send("focus on auth"));
        assert_eq!(control.drain(), vec!["focus on auth".to_owned()]);
        // Draining clears it: the child must not see the same instruction twice.
        assert!(control.drain().is_empty());
    }

    #[test]
    fn several_messages_arrive_in_order() {
        let control = AgentControl::new("audit", "chat-1");
        control.send("first");
        control.send("second");
        assert_eq!(control.drain(), vec!["first".to_owned(), "second".to_owned()]);
    }

    /// A message to a finished agent must be refused, not silently dropped.
    #[test]
    fn a_finished_agent_refuses_new_messages() {
        let control = AgentControl::new("audit", "chat-1");
        control.mark_done();
        assert!(!control.send("too late"), "must report the refusal");
        assert!(control.drain().is_empty());
    }

    #[test]
    fn an_empty_message_is_ignored() {
        let control = AgentControl::new("audit", "chat-1");
        assert!(!control.send("   "));
        assert!(control.drain().is_empty());
    }

    /// The flag and the queue must not race: a flag without a message would make
    /// the loop wake, consume nothing, and spin.
    #[test]
    fn the_pending_flag_never_announces_an_empty_queue() {
        let control = AgentControl::new("audit", "chat-1");
        for _ in 0..50 {
            let sent = control.send("x");
            assert!(sent);
            let drained = control.drain();
            assert_eq!(drained.len(), 1, "flag was set but nothing was queued");
        }
    }

    #[test]
    fn names_are_unique_while_running() {
        let registry = AgentRegistry::new();
        let first = AgentControl::new("audit", "chat-1");
        registry.register(first.clone()).unwrap();
        assert!(registry.register(AgentControl::new("audit", "chat-2")).is_err());

        // Once it finishes, the name can be reused.
        first.mark_done();
        assert!(registry.register(AgentControl::new("audit", "chat-3")).is_ok());
    }

    #[test]
    fn listing_reports_status_and_pending_work() {
        let registry = AgentRegistry::new();
        let control = AgentControl::new("audit", "chat-1");
        registry.register(control.clone()).unwrap();
        control.send("hurry");
        let views = registry.list();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].status, "running");
        assert_eq!(views[0].pending_messages, 1);

        control.request_interrupt();
        assert_eq!(registry.list()[0].status, "interrupting");
    }

    #[test]
    fn pruning_drops_only_finished_agents() {
        let registry = AgentRegistry::new();
        let done = AgentControl::new("old", "chat-1");
        done.mark_done();
        registry.register(done).unwrap();
        registry.register(AgentControl::new("live", "chat-2")).unwrap();

        registry.prune();
        let names: Vec<String> = registry.list().into_iter().map(|v| v.name).collect();
        assert_eq!(names, vec!["live".to_owned()]);
    }

    #[test]
    fn prune_orphans_drops_subagents_whose_parent_run_is_gone() {
        let registry = AgentRegistry::new();
        let orphan = AgentControl::with_parent("stuck-child", "child-1", "dead-parent");
        let active = AgentControl::with_parent("live-child", "child-2", "alive-parent");
        registry.register(orphan.clone()).unwrap();
        registry.register(active.clone()).unwrap();

        registry.prune_orphans(|parent_id| parent_id == "alive-parent");
        assert!(orphan.is_done(), "orphaned subagent must be marked done");
        assert!(!active.is_done());
        let names: Vec<String> = registry.list().into_iter().map(|v| v.name).collect();
        assert_eq!(names, vec!["live-child".to_owned()]);

        registry.mark_all_done();
        assert!(active.is_done());
        assert!(registry.list().is_empty());
    }

    #[test]
    fn register_unique_disambiguates_parallel_agents_and_reclaims_finished_names() {
        let registry = AgentRegistry::new();
        let a1 = registry.register_unique("subagent-test", "c1", "p1").unwrap();
        let a2 = registry.register_unique("subagent-test", "c2", "p1").unwrap();
        let a3 = registry.register_unique("subagent-test", "c3", "p1").unwrap();
        assert_eq!(a1.name, "subagent-test");
        assert_eq!(a2.name, "subagent-test-2");
        assert_eq!(a3.name, "subagent-test-3");

        a1.mark_done();
        let a4 = registry.register_unique("subagent-test", "c4", "p1").unwrap();
        assert_eq!(a4.name, "subagent-test");
    }
}
