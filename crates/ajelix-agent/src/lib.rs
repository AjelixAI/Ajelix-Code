//! Host-agnostic Ajelix agent engine.
//!
//! The crate mirrors the behavioral surface of the C# Ajelix Agent SDK without
//! depending on a UI, filesystem, database, or dependency-injection framework.
//! A Tauri host normally constructs [`provider::OpenAiCompatibleProvider`],
//! registers [`tools::AgentTool`] implementations, and passes those to
//! [`agent::Agent`]. Call [`agent::AgentRunner::run_streaming_from_store`] for a
//! durable chat, or `run`/`run_streaming` with explicit messages for a direct
//! run. Streams yield [`response::AgentResponseUpdate`]; terminal errors and
//! cancellation are updates, and every run ends with `LoopComplete`.
//!
//! * [`message`] contains provider-neutral messages, multimodal content and
//!   streamed tool-call data.
//! * [`context`], [`response`] and [`loop_state`] contain run configuration,
//!   output and iteration state. [`steering`] holds the run-local graceful-stop signal.
//!   [`defaults`] keeps SDK timing and budget parity.
//! * [`provider`] defines the provider trait and OpenAI-compatible HTTP/SSE
//!   implementation. [`observer`] receives one accounting record per HTTP call.
//! * [`tools`] provides schemas, registries, ordered concurrent execution and
//!   bounded output. No built-in tool performs host IO.
//! * [`memory`] provides stores, branch resolution, context preparation,
//!   compaction, hard input-budget trimming and provider-message sanitizing.
//! * [`middleware`] and [`resilience`] implement composable execution policies.
//! * [`orchestration`] contains sequential, parallel, iterative, debate and
//!   router orchestrators plus an agent factory/name registry.
//! * [`tokenizer`] is a standalone o200k_base utility with a chars/4 fallback.
//!
//! Cancellation uses [`tokio_util::sync::CancellationToken`]. Provider HTTP is
//! the only IO in this crate; persistence and host tools are explicit traits.

#![forbid(unsafe_code)]

pub mod agent;
pub mod agent_loop;
pub mod context;
pub mod defaults;
pub mod error;
pub mod fs_read_set;
pub mod injection;
pub mod loop_state;
pub mod memory;
pub mod message;
pub mod middleware;
pub mod observer;
pub mod orchestration;
pub mod provider;
pub mod resilience;
pub mod response;
mod run_collector;
pub mod steering;
pub mod tokenizer;
pub mod tools;

pub use agent::{Agent, AgentConfig, AgentRunner};
pub use context::{AgentRunContext, AgentRunOptions};
pub use error::{AgentError, ErrorKind, Result};
pub use message::{AgentContent, AgentContentPart, AgentMessage, AgentToolCall};
pub use response::{AgentResponse, AgentResponseUpdate, UpdateStream, UpdateType};
pub use steering::SteeringStop;
pub use tokio_util::sync::CancellationToken;
