// src/auth.rs
#![allow(unused)]
use hyper::{Body, Request};
use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tracing::{debug, warn};

use crate::config::{ApiKeyConfig, AuthConfig};

#[derive(Debug, Clone)]
pub enum AuthContext {
    ApiKey {
        key: String,
        name: String,
        permissions: Vec<String>,
    },
    Jwt {
        sub: String,
        permissions: Vec<String>,
        exp: usize,
    },
    Anonymous,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct JwtClaims {
    pub sub: String,
    pub permissions: Option<Vec<String>>,
    pub exp: usize,
    pub iat: usize,
}

pub struct AuthService {
    jwt_secret: String,
    api_keys: HashMap<String, ApiKeyConfig>,
}

impl AuthService {
    pub fn new(config: &AuthConfig) -> Self {
        Self {
            jwt_secret: config.jwt_secret.clone(),
            api_keys: config.api_keys.clone(),
        }
    }

    pub async fn authenticate(&self, req: &Request<Body>) -> Result<AuthContext, String> {
        // Try API Key authentication first
        if let Some(api_key) = self.extract_api_key(req) {
            return self.validate_api_key(&api_key).await;
        }

        // Try JWT authentication
        if let Some(jwt) = self.extract_jwt(req) {
            return self.validate_jwt(&jwt).await;
        }

        // No authentication provided - return anonymous context
        debug!("No authentication credentials provided, using anonymous context");
        Ok(AuthContext::Anonymous)
    }

    fn extract_api_key(&self, req: &Request<Body>) -> Option<String> {
        // Check X-API-Key header
        if let Some(header_value) = req.headers().get("x-api-key") {
            if let Ok(api_key) = header_value.to_str() {
                return Some(api_key.to_string());
            }
        }

        // Check Authorization header with API key format
        if let Some(auth_header) = req.headers().get("authorization") {
            if let Ok(auth_str) = auth_header.to_str() {
                if auth_str.starts_with("ApiKey ") {
                    return Some(auth_str.strip_prefix("ApiKey ").unwrap().to_string());
                }
            }
        }

        None
    }

    fn extract_jwt(&self, req: &Request<Body>) -> Option<String> {
        if let Some(auth_header) = req.headers().get("authorization") {
            if let Ok(auth_str) = auth_header.to_str() {
                if auth_str.starts_with("Bearer ") {
                    return Some(auth_str.strip_prefix("Bearer ").unwrap().to_string());
                }
            }
        }
        None
    }

    async fn validate_api_key(&self, api_key: &str) -> Result<AuthContext, String> {
        match self.api_keys.get(api_key) {
            Some(config) => {
                debug!("Valid API key found: {}", config.name);
                Ok(AuthContext::ApiKey {
                    key: api_key.to_string(),
                    name: config.name.clone(),
                    permissions: config.permissions.clone(),
                })
            }
            None => {
                warn!("Invalid API key provided");
                Err("Invalid API key".to_string())
            }
        }
    }

    async fn validate_jwt(&self, token: &str) -> Result<AuthContext, String> {
        let key = DecodingKey::from_secret(self.jwt_secret.as_ref());
        let validation = Validation::new(Algorithm::HS256);

        match decode::<JwtClaims>(token, &key, &validation) {
            Ok(token_data) => {
                let claims = token_data.claims;
                debug!("Valid JWT found for subject: {}", claims.sub);

                Ok(AuthContext::Jwt {
                    sub: claims.sub,
                    permissions: claims.permissions.unwrap_or_default(),
                    exp: claims.exp,
                })
            }
            Err(e) => {
                warn!("Invalid JWT token: {}", e);
                Err(format!("Invalid JWT: {}", e))
            }
        }
    }
}
