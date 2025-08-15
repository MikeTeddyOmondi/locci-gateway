// src/rate_limiter.rs
use dashmap::DashMap;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::time::Instant;
use tracing::{debug, error, warn};

use crate::auth::AuthContext;
use crate::config::{RateLimitConfig, RedisConfig};

pub struct RateLimiter {
    redis_client: Option<redis::Client>,
    local_cache: DashMap<String, RateLimitEntry>,
}

#[derive(Debug, Clone)]
struct RateLimitEntry {
    requests: u32,
    window_start: u64,
    last_request: Instant,
}

impl RateLimiter {
    pub async fn new(
        redis_config: Option<RedisConfig>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let redis_client = if let Some(config) = redis_config {
            match redis::Client::open(config.url.as_str()) {
                Ok(client) => {
                    // Test connection
                    match client.get_connection() {
                        Ok(_) => {
                            debug!("Successfully connected to Redis for rate limiting");
                            Some(client)
                        }
                        Err(e) => {
                            warn!("Failed to connect to Redis, falling back to local rate limiting: {}", e);
                            None
                        }
                    }
                }
                Err(e) => {
                    warn!(
                        "Failed to create Redis client, using local rate limiting: {}",
                        e
                    );
                    None
                }
            }
        } else {
            debug!("No Redis configuration provided, using local rate limiting");
            None
        };

        Ok(Self {
            redis_client,
            local_cache: DashMap::new(),
        })
    }

    pub async fn check_rate_limit(
        &self,
        key: &str,
        auth_context: &AuthContext,
    ) -> Result<bool, String> {
        let rate_limit_config = self.get_rate_limit_config(auth_context);

        if let Some(redis_client) = &self.redis_client {
            self.check_redis_rate_limit(redis_client, key, &rate_limit_config)
                .await
        } else {
            self.check_local_rate_limit(key, &rate_limit_config).await
        }
    }

    fn get_rate_limit_config(&self, auth_context: &AuthContext) -> RateLimitConfig {
        match auth_context {
            AuthContext::ApiKey { key, .. } => {
                debug!("Getting rate limit config for API key: {}", key);

                // In a real implementation, you'd get this from the config
                RateLimitConfig {
                    requests_per_minute: 100,
                    burst: Some(20),
                    window_seconds: Some(60),
                }
            }
            AuthContext::Jwt { .. } => RateLimitConfig {
                requests_per_minute: 200,
                burst: Some(50),
                window_seconds: Some(60),
            },
            AuthContext::Anonymous => RateLimitConfig {
                requests_per_minute: 60,
                burst: Some(10),
                window_seconds: Some(60),
            },
        }
    }

    async fn check_redis_rate_limit(
        &self,
        redis_client: &redis::Client,
        key: &str,
        config: &RateLimitConfig,
    ) -> Result<bool, String> {
        use redis::AsyncCommands;

        match redis_client.get_multiplexed_async_connection().await {
            Ok(mut conn) => {
                let window_seconds = config.window_seconds.unwrap_or(60);
                let current_time = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs();
                let window_start = current_time - (current_time % window_seconds as u64);

                let redis_key = format!("rate_limit:{}:{}", key, window_start);

                let current_count: u32 = conn.get(&redis_key).await.unwrap_or(0);

                if current_count >= config.requests_per_minute {
                    debug!("Rate limit exceeded in Redis for key: {}", key);
                    return Ok(false);
                }

                let _: () = conn
                    .incr(&redis_key, 1)
                    .await
                    .map_err(|e| format!("Redis incr error: {}", e))?;
                let _: () = conn
                    .expire(&redis_key, window_seconds as i64)
                    .await
                    .map_err(|e| format!("Redis expire error: {}", e))?;

                debug!(
                    "Rate limit check passed in Redis for key: {} ({}/{})",
                    key,
                    current_count + 1,
                    config.requests_per_minute
                );
                Ok(true)
            }
            Err(e) => {
                error!("Failed to get Redis connection: {}", e);
                // Fall back to local rate limiting
                self.check_local_rate_limit(key, config).await
            }
        }
    }

    async fn check_local_rate_limit(
        &self,
        key: &str,
        config: &RateLimitConfig,
    ) -> Result<bool, String> {
        let now = Instant::now();
        let current_time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let window_seconds = config.window_seconds.unwrap_or(60) as u64;
        let window_start = current_time - (current_time % window_seconds);

        let mut entry = self
            .local_cache
            .entry(key.to_string())
            .or_insert(RateLimitEntry {
                requests: 0,
                window_start,
                last_request: now,
            });

        // Reset if we're in a new window
        if entry.window_start != window_start {
            entry.requests = 0;
            entry.window_start = window_start;
        }

        // Check rate limit
        if entry.requests >= config.requests_per_minute {
            debug!("Rate limit exceeded locally for key: {}", key);
            return Ok(false);
        }

        entry.requests += 1;
        entry.last_request = now;

        debug!(
            "Rate limit check passed locally for key: {} ({}/{})",
            key, entry.requests, config.requests_per_minute
        );
        Ok(true)
    }
}
