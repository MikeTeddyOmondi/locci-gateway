// src/gateway.rs
use hyper::header::HeaderName;
use hyper::{Body, Client, Method, Request, Response, StatusCode, Uri};
use regex::Regex;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tracing::{debug, error, info, warn};

use crate::circuit_breaker::{CircuitBreakerManager, CircuitBreakerState};
use crate::config::{ApiRoute, Backend, Config};
use crate::middleware::MiddlewareChain;
use crate::rate_limiter::RateLimiter;

pub trait LoadBalancingStrategy: Send + Sync {
    fn select_backend<'a>(&self, backends: &'a [Backend]) -> Option<&'a Backend>;
    #[allow(dead_code)]
    fn name(&self) -> &'static str;
}

#[derive(Debug)]
pub struct RoundRobin {
    counter: Arc<Mutex<usize>>,
}

impl RoundRobin {
    pub fn new() -> Self {
        Self {
            counter: Arc::new(Mutex::new(0)),
        }
    }
}

impl LoadBalancingStrategy for RoundRobin {
    fn select_backend<'a>(&self, backends: &'a [Backend]) -> Option<&'a Backend> {
        if backends.is_empty() {
            return None;
        }

        let mut counter = self.counter.lock().unwrap();
        let index = *counter % backends.len();
        *counter = (*counter + 1) % backends.len();

        debug!("Round robin selected backend index: {}", index);
        backends.get(index)
    }

    fn name(&self) -> &'static str {
        "round_robin"
    }
}

pub struct ApiGateway {
    config: Config,
    middleware_chain: MiddlewareChain,
    strategies: HashMap<String, Arc<dyn LoadBalancingStrategy>>,
    client: Client<hyper::client::HttpConnector>,
    route_patterns: Vec<(Regex, String)>, // compiled regex patterns for route matching
    #[allow(dead_code)]
    rate_limiter: Arc<RateLimiter>,
    circuit_breaker_manager: Arc<CircuitBreakerManager>,
}

impl ApiGateway {
    pub async fn new(config: Config) -> Result<Self, Box<dyn std::error::Error>> {
        let mut strategies: HashMap<String, Arc<dyn LoadBalancingStrategy>> = HashMap::new();
        strategies.insert("round_robin".to_string(), Arc::new(RoundRobin::new()));

        // Compile route patterns for efficient matching
        let mut route_patterns = Vec::new();
        for (route_name, route_config) in &config.routes {
            let pattern = format!("^{}(/.*)?$", regex::escape(&route_config.path));
            let regex = Regex::new(&pattern)?;
            route_patterns.push((regex, route_name.clone()));
        }

        // Sort by path length (longest first for most specific matching)
        route_patterns.sort_by(|a, b| {
            let path_a = config.routes.get(&a.1).unwrap().path.len();
            let path_b = config.routes.get(&b.1).unwrap().path.len();
            path_b.cmp(&path_a)
        });

        let rate_limiter = Arc::new(RateLimiter::new(config.redis.clone()).await?);
        let circuit_breaker_manager = Arc::new(CircuitBreakerManager::new());
        let middleware_chain = MiddlewareChain::new(config.clone(), rate_limiter.clone()).await?;

        Ok(Self {
            config,
            middleware_chain,
            strategies,
            client: Client::new(),
            route_patterns,
            rate_limiter,
            circuit_breaker_manager,
        })
    }

    pub async fn handle_request(&self, req: Request<Body>) -> Result<Response<Body>, hyper::Error> {
        let start_time = Instant::now();

        // Apply middleware chain first
        match self.middleware_chain.process(req).await {
            Ok(req) => {
                // Find matching route
                let path = req.uri().path();
                let method = req.method();

                match self.find_matching_route(path, method) {
                    Some((route_name, route_config)) => {
                        info!("Matched route: {} for {} {}", route_name, method, path);
                        self.proxy_request(req, route_config, &route_name).await
                    }
                    None => {
                        warn!("No matching route found for {} {}", method, path);
                        Ok(Response::builder()
                            .status(StatusCode::NOT_FOUND)
                            .body(Body::from("Route not found"))
                            .unwrap())
                    }
                }
            }
            Err(response) => {
                let duration = start_time.elapsed();
                info!("Request blocked by middleware, duration: {:?}", duration);
                Ok(response)
            }
        }
    }

    fn find_matching_route(&self, path: &str, method: &Method) -> Option<(String, &ApiRoute)> {
        for (regex, route_name) in &self.route_patterns {
            if regex.is_match(path) {
                if let Some(route_config) = self.config.routes.get(route_name) {
                    // Check if method is allowed
                    if route_config.methods.iter().any(|m| m == method.as_str()) {
                        return Some((route_name.clone(), route_config));
                    }
                }
            }
        }
        None
    }

    async fn proxy_request(
        &self,
        mut req: Request<Body>,
        route: &ApiRoute,
        route_name: &str,
    ) -> Result<Response<Body>, hyper::Error> {
        // Check circuit breaker
        if let Some(_cb_config) = &route.circuit_breaker {
            let cb_state = self.circuit_breaker_manager.get_state(route_name).await;
            if matches!(cb_state, CircuitBreakerState::Open) {
                warn!("Circuit breaker is open for route: {}", route_name);
                return Ok(Response::builder()
                    .status(StatusCode::SERVICE_UNAVAILABLE)
                    .body(Body::from("Service temporarily unavailable"))
                    .unwrap());
            }
        }

        let strategy = self
            .strategies
            .get(&route.load_balancing.strategy)
            .unwrap_or_else(|| self.strategies.get("round_robin").unwrap());

        let backend = match strategy.select_backend(&route.backends) {
            Some(backend) => backend,
            None => {
                error!("No available backends for route: {}", route.path);
                return Ok(Response::builder()
                    .status(StatusCode::SERVICE_UNAVAILABLE)
                    .body(Body::from("No available backends"))
                    .unwrap());
            }
        };

        info!("Proxying request to backend: {}", backend.url);

        // Apply request transformations
        if let Some(transform) = &route.request_transform {
            self.apply_request_transform(&mut req, transform);
        }

        // Build backend URI
        let backend_uri = match format!(
            "{}{}",
            backend.url,
            req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("")
        )
        .parse::<Uri>()
        {
            Ok(uri) => uri,
            Err(e) => {
                error!("Failed to parse backend URI: {}", e);
                return Ok(Response::builder()
                    .status(StatusCode::INTERNAL_SERVER_ERROR)
                    .body(Body::from("Invalid backend URI"))
                    .unwrap());
            }
        };

        *req.uri_mut() = backend_uri;

        // Remove hop-by-hop headers
        self.clean_request_headers(req.headers_mut());

        // Make request with timeout
        let timeout = std::time::Duration::from_secs(
            backend
                .timeout_seconds
                .or(route.timeout_seconds)
                .unwrap_or(30),
        );

        let request_future = self.client.request(req);
        let response_result = tokio::time::timeout(timeout, request_future).await;

        match response_result {
            Ok(Ok(mut response)) => {
                debug!(
                    "Successfully proxied request, status: {}",
                    response.status()
                );

                // Record success for circuit breaker
                if route.circuit_breaker.is_some() {
                    self.circuit_breaker_manager
                        .record_success(route_name)
                        .await;
                }

                // Apply response transformations
                if let Some(transform) = &route.response_transform {
                    self.apply_response_transform(&mut response, transform);
                }

                Ok(response)
            }
            Ok(Err(e)) => {
                error!("Failed to proxy request to {}: {}", backend.url, e);

                // Record failure for circuit breaker
                if route.circuit_breaker.is_some() {
                    self.circuit_breaker_manager
                        .record_failure(route_name)
                        .await;
                }

                Ok(Response::builder()
                    .status(StatusCode::BAD_GATEWAY)
                    .body(Body::from("Backend unavailable"))
                    .unwrap())
            }
            Err(_) => {
                error!("Request timeout to backend: {}", backend.url);

                // Record failure for circuit breaker
                if route.circuit_breaker.is_some() {
                    self.circuit_breaker_manager
                        .record_failure(route_name)
                        .await;
                }

                Ok(Response::builder()
                    .status(StatusCode::GATEWAY_TIMEOUT)
                    .body(Body::from("Backend timeout"))
                    .unwrap())
            }
        }
    }

    fn apply_request_transform(
        &self,
        req: &mut Request<Body>,
        transform: &crate::config::TransformConfig,
    ) {
        if let Some(add_headers) = &transform.add_headers {
            for (key, value) in add_headers {
                req.headers_mut()
                    .insert(key.parse::<HeaderName>().unwrap(), value.parse().unwrap());
            }
        }

        if let Some(remove_headers) = &transform.remove_headers {
            for header in remove_headers {
                req.headers_mut().remove(header);
            }
        }
    }

    fn apply_response_transform(
        &self,
        response: &mut Response<Body>,
        transform: &crate::config::TransformConfig,
    ) {
        if let Some(add_headers) = &transform.add_headers {
            for (key, value) in add_headers {
                response
                    .headers_mut()
                    .insert(key.parse::<HeaderName>().unwrap(), value.parse().unwrap());
            }
        }

        if let Some(remove_headers) = &transform.remove_headers {
            for header in remove_headers {
                response.headers_mut().remove(header);
            }
        }
    }

    fn clean_request_headers(&self, headers: &mut hyper::HeaderMap) {
        headers.remove("connection");
        headers.remove("proxy-connection");
        headers.remove("te");
        headers.remove("trailer");
        headers.remove("upgrade");
        headers.remove("host"); // Will be set by hyper
    }
}
