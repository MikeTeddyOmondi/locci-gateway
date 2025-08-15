// src/circuit_breaker.rs
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;
use tokio::time::{Duration, Instant};
use tracing::{debug, info, warn};

#[derive(Debug, Clone, PartialEq)]
pub enum CircuitBreakerState {
    Closed,   // Normal operation
    Open,     // Failing, rejecting requests
    HalfOpen, // Testing if service recovered
}

#[derive(Debug)]
struct CircuitBreakerData {
    state: CircuitBreakerState,
    failure_count: u32,
    last_failure_time: Option<Instant>,
    last_success_time: Option<Instant>,
    next_retry_time: Option<Instant>,
}

impl CircuitBreakerData {
    fn new() -> Self {
        Self {
            state: CircuitBreakerState::Closed,
            failure_count: 0,
            last_failure_time: None,
            last_success_time: None,
            next_retry_time: None,
        }
    }
}

pub struct CircuitBreakerManager {
    circuit_breakers: Arc<RwLock<HashMap<String, CircuitBreakerData>>>,
}

impl CircuitBreakerManager {
    pub fn new() -> Self {
        Self {
            circuit_breakers: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub async fn get_state(&self, service_name: &str) -> CircuitBreakerState {
        let mut breakers = self.circuit_breakers.write().await;
        let breaker = breakers
            .entry(service_name.to_string())
            .or_insert_with(CircuitBreakerData::new);

        let now = Instant::now();

        match &breaker.state {
            CircuitBreakerState::Open => {
                // Check if we should transition to half-open
                if let Some(retry_time) = breaker.next_retry_time {
                    if now >= retry_time {
                        info!(
                            "Circuit breaker transitioning to half-open for: {}",
                            service_name
                        );
                        breaker.state = CircuitBreakerState::HalfOpen;
                        return CircuitBreakerState::HalfOpen;
                    }
                }
                CircuitBreakerState::Open
            }
            state => state.clone(),
        }
    }

    pub async fn record_success(&self, service_name: &str) {
        let mut breakers = self.circuit_breakers.write().await;
        let breaker = breakers
            .entry(service_name.to_string())
            .or_insert_with(CircuitBreakerData::new);

        let now = Instant::now();
        breaker.last_success_time = Some(now);

        match &breaker.state {
            CircuitBreakerState::HalfOpen => {
                info!(
                    "Circuit breaker closing after successful request: {}",
                    service_name
                );
                breaker.state = CircuitBreakerState::Closed;
                breaker.failure_count = 0;
            }
            CircuitBreakerState::Closed => {
                // Reset failure count on success
                breaker.failure_count = 0;
            }
            CircuitBreakerState::Open => {
                // This shouldn't happen, but handle it gracefully
                warn!(
                    "Received success for open circuit breaker: {}",
                    service_name
                );
            }
        }

        debug!("Recorded success for circuit breaker: {}", service_name);
    }

    pub async fn record_failure(&self, service_name: &str) {
        let mut breakers = self.circuit_breakers.write().await;
        let breaker = breakers
            .entry(service_name.to_string())
            .or_insert_with(CircuitBreakerData::new);

        let now = Instant::now();
        breaker.last_failure_time = Some(now);
        breaker.failure_count += 1;

        // Configuration - in a real implementation, these would come from config
        let failure_threshold = 5;
        let recovery_timeout = Duration::from_secs(60);

        match &breaker.state {
            CircuitBreakerState::Closed => {
                if breaker.failure_count >= failure_threshold {
                    warn!(
                        "Circuit breaker opening due to {} failures for: {}",
                        breaker.failure_count, service_name
                    );
                    breaker.state = CircuitBreakerState::Open;
                    breaker.next_retry_time = Some(now + recovery_timeout);
                }
            }
            CircuitBreakerState::HalfOpen => {
                warn!(
                    "Circuit breaker reopening after failed test request: {}",
                    service_name
                );
                breaker.state = CircuitBreakerState::Open;
                breaker.next_retry_time = Some(now + recovery_timeout);
            }
            CircuitBreakerState::Open => {
                // Already open, just update the retry time
                breaker.next_retry_time = Some(now + recovery_timeout);
            }
        }

        debug!(
            "Recorded failure for circuit breaker: {} (count: {})",
            service_name, breaker.failure_count
        );
    }
}
