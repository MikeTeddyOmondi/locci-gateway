// src/middleware.rs
use hyper::{Body, Request, Response, StatusCode};
use std::sync::Arc;
use std::time::Instant;
use tracing::{debug, error, info, warn, Instrument};
use uuid::Uuid;

use crate::auth::{AuthContext, AuthService};
use crate::config::Config;
use crate::rate_limiter::RateLimiter;

pub struct MiddlewareChain {
    config: Config,
    auth_service: AuthService,
    rate_limiter: Arc<RateLimiter>,
}

impl MiddlewareChain {
    pub async fn new(
        config: Config,
        rate_limiter: Arc<RateLimiter>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let auth_service = AuthService::new(&config.auth);

        Ok(Self {
            config,
            auth_service,
            rate_limiter,
        })
    }

    pub async fn process(&self, req: Request<Body>) -> Result<Request<Body>, Response<Body>> {
        let request_id = Uuid::new_v4().to_string();

        let span = tracing::info_span!(
            "api_gateway_request",
            request_id = %request_id,
            method = %req.method(),
            path = %req.uri().path(),
            user_agent = ?req.headers().get("user-agent").and_then(|h| h.to_str().ok())
        );

        async move {
            let start_time = Instant::now();

            info!("Processing API request");
            debug!("Request headers: {:?}", req.headers());

            // 1. Request size validation
            let req = match self.validate_request_size(req).await {
                Ok(req) => req,
                Err(response) => return Err(response),
            };

            // 2. Authentication
            let (req, auth_context) = match self.authenticate(req).await {
                Ok(result) => result,
                Err(response) => return Err(response),
            };

            // 3. Rate limiting
            let req = match self.apply_rate_limiting(req, &auth_context).await {
                Ok(req) => req,
                Err(response) => return Err(response),
            };

            // 4. Authorization (permissions check)
            let req = match self.authorize(req, &auth_context).await {
                Ok(req) => req,
                Err(response) => return Err(response),
            };

            let duration = start_time.elapsed();
            info!("Middleware chain completed in {:?}", duration);

            Ok(req)
        }
        .instrument(span)
        .await
    }

    async fn validate_request_size(
        &self,
        req: Request<Body>,
    ) -> Result<Request<Body>, Response<Body>> {
        if let Some(max_size) = self.config.server.max_request_size {
            if let Some(content_length) = req.headers().get("content-length") {
                if let Ok(length_str) = content_length.to_str() {
                    if let Ok(length) = length_str.parse::<usize>() {
                        if length > max_size {
                            warn!("Request size {} exceeds limit {}", length, max_size);
                            return Err(Response::builder()
                                .status(StatusCode::PAYLOAD_TOO_LARGE)
                                .body(Body::from("Request too large"))
                                .unwrap());
                        }
                    }
                }
            }
        }
        Ok(req)
    }

    async fn authenticate(
        &self,
        req: Request<Body>,
    ) -> Result<(Request<Body>, AuthContext), Response<Body>> {
        match self.auth_service.authenticate(&req).await {
            Ok(auth_context) => {
                info!("Authentication successful: {:?}", auth_context);
                Ok((req, auth_context))
            }
            Err(e) => {
                warn!("Authentication failed: {}", e);
                Err(Response::builder()
                    .status(StatusCode::UNAUTHORIZED)
                    .body(Body::from("Authentication required"))
                    .unwrap())
            }
        }
    }

    async fn apply_rate_limiting(
        &self,
        req: Request<Body>,
        auth_context: &AuthContext,
    ) -> Result<Request<Body>, Response<Body>> {
        let identifier = match auth_context {
            AuthContext::ApiKey { key, .. } => key.clone(),
            AuthContext::Jwt { sub, .. } => sub.clone(),
            AuthContext::Anonymous => {
                // Use IP address for anonymous users
                req.headers()
                    .get("x-forwarded-for")
                    .or_else(|| req.headers().get("x-real-ip"))
                    .and_then(|h| h.to_str().ok())
                    .unwrap_or("unknown")
                    .to_string()
            }
        };

        let path = req.uri().path();
        let rate_limit_key = format!("{}:{}", identifier, path);

        match self
            .rate_limiter
            .check_rate_limit(&rate_limit_key, auth_context)
            .await
        {
            Ok(true) => {
                debug!("Rate limit check passed for {}", rate_limit_key);
                Ok(req)
            }
            Ok(false) => {
                warn!("Rate limit exceeded for {}", rate_limit_key);
                Err(Response::builder()
                    .status(StatusCode::TOO_MANY_REQUESTS)
                    .header("Retry-After", "60")
                    .body(Body::from("Rate limit exceeded"))
                    .unwrap())
            }
            Err(e) => {
                error!("Rate limit check error: {}", e);
                // Allow request to proceed on rate limiter errors
                Ok(req)
            }
        }
    }

    async fn authorize(
        &self,
        req: Request<Body>,
        auth_context: &AuthContext,
    ) -> Result<Request<Body>, Response<Body>> {
        let path = req.uri().path();

        // Find the route configuration for this path
        let route_config = self
            .config
            .routes
            .values()
            .find(|route| path.starts_with(&route.path))
            .ok_or_else(|| {
                Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Body::from("Route not found"))
                    .unwrap()
            })?;

        // Check if authentication is required
        if !route_config.auth.required {
            debug!("No authentication required for route");
            return Ok(req);
        }

        // Check permissions
        if !route_config.auth.permissions.is_empty() {
            let user_permissions = match auth_context {
                AuthContext::ApiKey { permissions, .. } => permissions,
                AuthContext::Jwt { permissions, .. } => permissions,
                AuthContext::Anonymous => &vec![],
            };

            let has_permission = route_config
                .auth
                .permissions
                .iter()
                .any(|required_perm| user_permissions.contains(required_perm));

            if !has_permission {
                warn!(
                    "Insufficient permissions for route: {:?}",
                    route_config.auth.permissions
                );
                return Err(Response::builder()
                    .status(StatusCode::FORBIDDEN)
                    .body(Body::from("Insufficient permissions"))
                    .unwrap());
            }
        }

        info!("Authorization successful");
        Ok(req)
    }
}
