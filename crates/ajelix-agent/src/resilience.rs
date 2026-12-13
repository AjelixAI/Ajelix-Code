//! Retry, timeout and per-endpoint circuit breaking for agent execution.

use crate::defaults;
use crate::error::{AgentError, ErrorKind, Result};
use crate::CancellationToken;
use async_trait::async_trait;
use futures::future::BoxFuture;
use rand::Rng;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::response::AgentResponse;

pub type ResilienceOperation =
    Box<dyn FnMut(CancellationToken) -> BoxFuture<'static, Result<AgentResponse>> + Send>;

#[async_trait]
pub trait ResiliencePipeline: Send + Sync {
    async fn execute(
        &self,
        operation: ResilienceOperation,
        cancellation: CancellationToken,
    ) -> Result<AgentResponse>;
}

#[derive(Debug, Clone)]
pub struct NoOpResiliencePipeline;

impl NoOpResiliencePipeline {
    pub fn instance() -> Arc<dyn ResiliencePipeline> {
        static INSTANCE: LazyLock<Arc<dyn ResiliencePipeline>> =
            LazyLock::new(|| Arc::new(NoOpResiliencePipeline));
        INSTANCE.clone()
    }
}

#[async_trait]
impl ResiliencePipeline for NoOpResiliencePipeline {
    async fn execute(
        &self,
        mut operation: ResilienceOperation,
        cancellation: CancellationToken,
    ) -> Result<AgentResponse> {
        operation(cancellation).await
    }
}

#[derive(Debug, Clone)]
pub struct ResilienceOptions {
    pub max_retries: u32,
    pub initial_retry_delay: Duration,
    pub max_retry_delay: Duration,
    pub backoff_multiplier: f64,
    pub jitter_factor: f64,
    pub circuit_breaker_failures: u32,
    pub circuit_breaker_duration: Duration,
    pub global_timeout: Duration,
}

impl Default for ResilienceOptions {
    fn default() -> Self {
        Self {
            max_retries: defaults::resilience::MAX_RETRIES,
            initial_retry_delay: Duration::from_millis(
                defaults::resilience::INITIAL_RETRY_DELAY_MS,
            ),
            max_retry_delay: Duration::from_millis(defaults::resilience::MAX_RETRY_DELAY_MS),
            backoff_multiplier: defaults::resilience::BACKOFF_MULTIPLIER,
            jitter_factor: defaults::resilience::JITTER_FACTOR,
            circuit_breaker_failures: defaults::resilience::CIRCUIT_BREAKER_FAILURES,
            circuit_breaker_duration: Duration::from_secs(
                defaults::resilience::CIRCUIT_BREAKER_DURATION_SECONDS,
            ),
            global_timeout: Duration::from_secs(defaults::resilience::GLOBAL_TIMEOUT_MINUTES * 60),
        }
    }
}

#[derive(Debug, Default)]
pub struct CircuitState {
    failures: u32,
    opened_until: Option<Instant>,
    half_open_in_flight: bool,
}

/// One circuit per provider endpoint; a failing model never opens another's circuit.
#[derive(Clone)]
pub struct ProviderCircuitBreakerRegistry {
    states: Arc<RwLock<HashMap<String, Arc<Mutex<CircuitState>>>>>,
}

impl ProviderCircuitBreakerRegistry {
    pub fn new(_options: ResilienceOptions) -> Self {
        Self {
            states: Arc::new(RwLock::new(HashMap::new())),
        }
    }
    pub fn get_or_create(&self, provider_key: &str) -> Arc<Mutex<CircuitState>> {
        let key = provider_key.to_lowercase();
        if let Some(state) = self
            .states
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(&key)
        {
            return state.clone();
        }
        self.states
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(CircuitState::default())))
            .clone()
    }
    pub fn len(&self) -> usize {
        self.states.read().unwrap_or_else(|p| p.into_inner()).len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Clone)]
pub struct DefaultResiliencePipeline {
    options: ResilienceOptions,
    circuit: Option<Arc<Mutex<CircuitState>>>,
}

impl DefaultResiliencePipeline {
    fn before_call(&self) -> Result<()> {
        let Some(circuit) = &self.circuit else {
            return Ok(());
        };
        let mut state = circuit.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(until) = state.opened_until {
            if Instant::now() < until {
                return Err(AgentError::new(
                    ErrorKind::CircuitOpen,
                    "Provider circuit is open after repeated transient failures",
                )
                .recoverable(true));
            }
            if state.half_open_in_flight {
                return Err(AgentError::new(
                    ErrorKind::CircuitOpen,
                    "Provider circuit is testing recovery",
                )
                .recoverable(true));
            }
            state.half_open_in_flight = true;
        }
        Ok(())
    }

    fn success(&self) {
        if let Some(circuit) = &self.circuit {
            let mut state = circuit.lock().unwrap_or_else(|p| p.into_inner());
            state.failures = 0;
            state.opened_until = None;
            state.half_open_in_flight = false;
        }
    }

    fn failure(&self) {
        if let Some(circuit) = &self.circuit {
            let mut state = circuit.lock().unwrap_or_else(|p| p.into_inner());
            state.half_open_in_flight = false;
            state.failures = state.failures.saturating_add(1);
            if state.failures >= self.options.circuit_breaker_failures {
                state.opened_until = Some(Instant::now() + self.options.circuit_breaker_duration);
                state.failures = 0;
            }
        }
    }

    async fn execute_inner(
        &self,
        mut operation: ResilienceOperation,
        cancellation: CancellationToken,
    ) -> Result<AgentResponse> {
        let mut attempt = 0_u32;
        loop {
            if cancellation.is_cancelled() {
                return Err(AgentError::cancelled());
            }
            self.before_call()?;
            let token = cancellation.child_token();
            let result = operation(token).await;
            match result {
                Ok(value) => {
                    self.success();
                    return Ok(value);
                }
                Err(error) if error.kind == ErrorKind::Cancelled || cancellation.is_cancelled() => {
                    return Err(AgentError::cancelled())
                }
                Err(error)
                    if !is_transient_error(&error) || attempt >= self.options.max_retries =>
                {
                    if is_transient_error(&error) {
                        self.failure();
                    }
                    return Err(error);
                }
                Err(error) => {
                    self.failure();
                    attempt += 1;
                    let delay = retry_delay(&error, attempt, &self.options);
                    let sleep = tokio::time::sleep(delay);
                    tokio::pin!(sleep);
                    tokio::select! {
                        _ = cancellation.cancelled() => return Err(AgentError::cancelled()),
                        _ = &mut sleep => {}
                    }
                }
            }
        }
    }
}

#[async_trait]
impl ResiliencePipeline for DefaultResiliencePipeline {
    async fn execute(
        &self,
        operation: ResilienceOperation,
        cancellation: CancellationToken,
    ) -> Result<AgentResponse> {
        // Polly's 24-hour strategy limit is preserved: longer runs are bounded by
        // AgentLoop's own timeout instead of being wrapped in a second timeout.
        if self.options.global_timeout.is_zero()
            || self.options.global_timeout > Duration::from_secs(24 * 60 * 60)
        {
            return self.execute_inner(operation, cancellation).await;
        }
        let work = self.execute_inner(operation, cancellation.clone());
        tokio::select! {
            _ = cancellation.cancelled() => Err(AgentError::cancelled()),
            result = tokio::time::timeout(self.options.global_timeout, work) => match result {
                Ok(result) => result,
                Err(_) => Err(AgentError::timeout("The agent operation timed out")),
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct ResiliencePipelineBuilder {
    options: ResilienceOptions,
    provider_key: Option<String>,
    registry: Option<ProviderCircuitBreakerRegistry>,
}

impl ResiliencePipelineBuilder {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn add_retry(mut self, max_retries: u32, initial: Duration, maximum: Duration) -> Self {
        self.options.max_retries = max_retries;
        self.options.initial_retry_delay = initial;
        self.options.max_retry_delay = maximum;
        self
    }
    pub fn add_timeout(mut self, timeout: Duration) -> Self {
        self.options.global_timeout = timeout;
        self
    }
    pub fn with_circuit_breaker(
        mut self,
        provider_key: impl Into<String>,
        registry: ProviderCircuitBreakerRegistry,
    ) -> Self {
        self.provider_key = Some(provider_key.into());
        self.registry = Some(registry);
        self
    }
    pub fn build(self) -> DefaultResiliencePipeline {
        let circuit = self.provider_key.map(|key| {
            self.registry
                .unwrap_or_else(|| ProviderCircuitBreakerRegistry::new(self.options.clone()))
                .get_or_create(&key)
        });
        DefaultResiliencePipeline {
            options: self.options,
            circuit,
        }
    }
}

fn retry_delay(error: &AgentError, attempt: u32, options: &ResilienceOptions) -> Duration {
    if let Some(delay) = error.retry_after() {
        return delay.min(Duration::from_secs(120));
    }
    let base = (options.initial_retry_delay.as_secs_f64()
        * options
            .backoff_multiplier
            .powi(attempt.saturating_sub(1) as i32))
    .min(options.max_retry_delay.as_secs_f64());
    let jitter = base * options.jitter_factor * (rand::thread_rng().gen::<f64>() * 2.0 - 1.0);
    Duration::from_secs_f64((base + jitter).max(0.001))
}

/// Transient provider/network failures, including nested SDK error classes.
pub fn is_transient_error(error: &AgentError) -> bool {
    if error.is_transient()
        || matches!(error.http_status, Some(429 | 500 | 502 | 503 | 504) | None)
            && error.kind == ErrorKind::Http
    {
        return true;
    }
    let message = error.message.to_lowercase();
    [
        "429",
        "500",
        "502",
        "503",
        "504",
        "rate limit",
        "rate_limit",
        "overloaded",
        "too many requests",
        "server_error",
        "temporarily unavailable",
        "upstream error",
        "request rate",
        "network error",
        "connection reset",
        "connection closed",
        "connection refused",
        "an error occurred",
        "provider error",
        "timed out",
        "timeout",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}
