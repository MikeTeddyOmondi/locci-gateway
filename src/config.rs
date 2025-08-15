// src/config.rs
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tokio::fs;
use tracing::{info, error};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub server: ServerConfig,
    pub auth: AuthConfig,
    pub redis: Option<RedisConfig>,
    pub routes: HashMap<String, ApiRoute>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    pub bind_address: String,
    pub timeout_seconds: Option<u64>,
    pub max_request_size: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthConfig {
    pub jwt_secret: String,
    pub api_keys: HashMap<String, ApiKeyConfig>,
    pub default_rate_limit: RateLimitConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiKeyConfig {
    pub name: String,
    pub permissions: Vec<String>,
    pub rate_limit: Option<RateLimitConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedisConfig {
    pub url: String,
    pub connection_pool_size: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiRoute {
    pub path: String,
    pub methods: Vec<String>,
    pub auth: AuthRequirement,
    pub rate_limit: Option<RateLimitConfig>,
    pub request_transform: Option<TransformConfig>,
    pub response_transform: Option<TransformConfig>,
    pub circuit_breaker: Option<CircuitBreakerConfig>,
    pub backends: Vec<Backend>,
    pub load_balancing: LoadBalancingConfig,
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthRequirement {
    pub required: bool,
    pub auth_type: String, // "jwt", "api_key", "none"
    pub permissions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RateLimitConfig {
    pub requests_per_minute: u32,
    pub burst: Option<u32>,
    pub window_seconds: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransformConfig {
    pub add_headers: Option<HashMap<String, String>>,
    pub remove_headers: Option<Vec<String>>,
    pub modify_path: Option<String>,
    pub add_query_params: Option<HashMap<String, String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CircuitBreakerConfig {
    pub failure_threshold: u32,
    pub timeout_seconds: u64,
    pub recovery_timeout_seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Backend {
    pub url: String,
    pub weight: Option<u32>,
    pub health_check_path: Option<String>,
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadBalancingConfig {
    pub strategy: String, // "round_robin", "weighted_round_robin", "least_connections"
}

impl Config {
    pub async fn load(path: &str) -> Result<Self, Box<dyn std::error::Error>> {
        match fs::read_to_string(path).await {
            Ok(content) => {
                let config: Config = serde_json::from_str(&content)?;
                info!("Successfully loaded configuration from {}", path);
                Ok(config)
            },
            Err(e) => {
                error!("Failed to read config file {}: {}", path, e);
                info!("Creating default configuration");
                let default_config = Self::default();
                let json = serde_json::to_string_pretty(&default_config)?;
                fs::write(path, json).await?;
                info!("Default configuration written to {}", path);
                Ok(default_config)
            }
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        let mut routes = HashMap::new();
        
        routes.insert("users_api".to_string(), ApiRoute {
            path: "/api/users".to_string(),
            methods: vec!["GET".to_string(), "POST".to_string()],
            auth: AuthRequirement {
                required: true,
                auth_type: "jwt".to_string(),
                permissions: vec!["users:read".to_string(), "users:write".to_string()],
            },
            rate_limit: Some(RateLimitConfig {
                requests_per_minute: 100,
                burst: Some(20),
                window_seconds: Some(60),
            }),
            request_transform: Some(TransformConfig {
                add_headers: Some({
                    let mut headers = HashMap::new();
                    headers.insert("X-Service".to_string(), "user-service".to_string());
                    headers
                }),
                remove_headers: None,
                modify_path: None,
                add_query_params: None,
            }),
            response_transform: None,
            circuit_breaker: Some(CircuitBreakerConfig {
                failure_threshold: 5,
                timeout_seconds: 30,
                recovery_timeout_seconds: 60,
            }),
            backends: vec![
                Backend {
                    url: "http://127.0.0.1:8001".to_string(),
                    weight: Some(1),
                    health_check_path: Some("/health".to_string()),
                    timeout_seconds: Some(10),
                },
                Backend {
                    url: "http://127.0.0.1:8002".to_string(),
                    weight: Some(1),
                    health_check_path: Some("/health".to_string()),
                    timeout_seconds: Some(10),
                },
            ],
            load_balancing: LoadBalancingConfig {
                strategy: "round_robin".to_string(),
            },
            timeout_seconds: Some(30),
        });

        routes.insert("public_api".to_string(), ApiRoute {
            path: "/public".to_string(),
            methods: vec!["GET".to_string()],
            auth: AuthRequirement {
                required: false,
                auth_type: "none".to_string(),
                permissions: vec![],
            },
            rate_limit: Some(RateLimitConfig {
                requests_per_minute: 1000,
                burst: Some(100),
                window_seconds: Some(60),
            }),
            request_transform: None,
            response_transform: None,
            circuit_breaker: None,
            backends: vec![
                Backend {
                    url: "http://127.0.0.1:8080".to_string(),
                    weight: Some(1),
                    health_check_path: None,
                    timeout_seconds: Some(5),
                },
            ],
            load_balancing: LoadBalancingConfig {
                strategy: "round_robin".to_string(),
            },
            timeout_seconds: Some(10),
        });

        let mut api_keys = HashMap::new();
        api_keys.insert("demo-key-123".to_string(), ApiKeyConfig {
            name: "Demo Application".to_string(),
            permissions: vec!["users:read".to_string()],
            rate_limit: Some(RateLimitConfig {
                requests_per_minute: 50,
                burst: Some(10),
                window_seconds: Some(60),
            }),
        });

        Config {
            server: ServerConfig {
                bind_address: "127.0.0.1:5454".to_string(),
                timeout_seconds: Some(30),
                max_request_size: Some(1048576), // 1MB
            },
            auth: AuthConfig {
                jwt_secret: "your-super-secret-jwt-key-change-this".to_string(),
                api_keys,
                default_rate_limit: RateLimitConfig {
                    requests_per_minute: 60,
                    burst: Some(10),
                    window_seconds: Some(60),
                },
            },
            redis: Some(RedisConfig {
                url: "redis://127.0.0.1:6379".to_string(),
                connection_pool_size: Some(10),
            }),
            routes,
        }
    }
}
