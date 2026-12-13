//! Composable agent-run middleware using the SDK's next-delegate pattern.

use crate::context::{AgentRunContext, StateBag};
use crate::error::Result;
use crate::message::AgentMessage;
use crate::response::AgentResponse;
use crate::CancellationToken;
use async_trait::async_trait;
use futures::future::BoxFuture;
use std::fmt;
use std::future::Future;
use std::sync::Arc;

/// State supplied to each middleware and, ultimately, the agent terminal.
///
/// `items` is request-local shared state, separate from the cross-agent state in
/// [`AgentRunContext`]. Cloning a context clones the item bag just like the SDK's
/// per-request dictionary is copied only when a caller explicitly does so.
#[derive(Clone)]
pub struct AgentMiddlewareContext {
    pub messages: Vec<AgentMessage>,
    pub run_context: AgentRunContext,
    pub agent_id: String,
    pub items: StateBag,
}

impl AgentMiddlewareContext {
    pub fn new(
        messages: Vec<AgentMessage>,
        run_context: AgentRunContext,
        agent_id: impl Into<String>,
    ) -> Self {
        Self {
            messages,
            run_context,
            agent_id: agent_id.into(),
            items: StateBag::default(),
        }
    }
}

impl fmt::Debug for AgentMiddlewareContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentMiddlewareContext")
            .field("messages", &self.messages)
            .field("run_context", &self.run_context)
            .field("agent_id", &self.agent_id)
            .field("items", &self.items)
            .finish()
    }
}

/// The remaining pipeline. Each delegate owns its downstream chain, so a
/// middleware may invoke it once, short-circuit, or propagate its error.
pub type AgentMiddlewareNext = Arc<
    dyn Fn(AgentMiddlewareContext) -> BoxFuture<'static, Result<AgentResponse>>
        + Send
        + Sync
        + 'static,
>;

#[async_trait]
pub trait AgentMiddleware: Send + Sync {
    /// Lower values execute first. Equal values retain registration order.
    fn order(&self) -> i32;

    async fn invoke(
        &self,
        context: AgentMiddlewareContext,
        next: AgentMiddlewareNext,
        cancellation: CancellationToken,
    ) -> Result<AgentResponse>;
}

/// An ordered, reusable middleware pipeline.
#[derive(Clone, Default)]
pub struct AgentMiddlewarePipeline {
    middlewares: Vec<Arc<dyn AgentMiddleware>>,
}

impl fmt::Debug for AgentMiddlewarePipeline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentMiddlewarePipeline")
            .field("middleware_count", &self.middlewares.len())
            .finish()
    }
}

impl AgentMiddlewarePipeline {
    pub fn new(middlewares: impl IntoIterator<Item = Arc<dyn AgentMiddleware>>) -> Self {
        let mut middlewares: Vec<_> = middlewares.into_iter().collect();
        // `sort_by_key` is stable, matching LINQ OrderBy for equal Order values.
        middlewares.sort_by_key(|middleware| middleware.order());
        Self { middlewares }
    }

    pub fn is_empty(&self) -> bool {
        self.middlewares.is_empty()
    }
    pub fn len(&self) -> usize {
        self.middlewares.len()
    }

    /// Executes the chain from outside in. The terminal is called directly when
    /// no middleware is registered. Errors are never converted into successes.
    pub async fn execute<F, Fut>(
        &self,
        context: AgentMiddlewareContext,
        terminal: F,
        cancellation: CancellationToken,
    ) -> Result<AgentResponse>
    where
        F: Fn(AgentMiddlewareContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<AgentResponse>> + Send + 'static,
    {
        let terminal: AgentMiddlewareNext = Arc::new(move |context| Box::pin(terminal(context)));
        self.execute_with_next(context, terminal, cancellation)
            .await
    }

    /// Boxed-terminal counterpart for dynamically assembled hosts.
    pub async fn execute_with_next(
        &self,
        context: AgentMiddlewareContext,
        terminal: AgentMiddlewareNext,
        cancellation: CancellationToken,
    ) -> Result<AgentResponse> {
        let mut pipeline = terminal;
        for middleware in self.middlewares.iter().rev() {
            let middleware = Arc::clone(middleware);
            let next = Arc::clone(&pipeline);
            let cancellation = cancellation.clone();
            pipeline = Arc::new(move |context| {
                let middleware = Arc::clone(&middleware);
                let next = Arc::clone(&next);
                let cancellation = cancellation.clone();
                Box::pin(async move { middleware.invoke(context, next, cancellation).await })
            });
        }
        pipeline(context).await
    }
}
