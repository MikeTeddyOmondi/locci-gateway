use hyper::{service::service_fn, Server};
use std::net::SocketAddr;
use std::sync::Arc;
use tower::make::Shared;
use tracing::{info, warn, debug};

mod auth;
mod circuit_breaker;
mod config;
mod gateway;
mod middleware;
mod rate_limiter;
mod transformers;

use config::Config;
use gateway::ApiGateway;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Simple, guaranteed-to-work tracing setup
    tracing_subscriber::fmt()
        .with_env_filter(
            std::env::var("RUST_LOG")
                .unwrap_or_else(|_| "locci_gateway=debug,info".into())
        )
        .with_target(true)  // Show module names to verify what's logging
        .with_level(true)
        .init();

    // Test logging immediately
    info!("🚀 Starting Locci API Gateway...");
    info!("Tracing system initialized");
    debug!("Debug level logging active");
    
    // Load configuration
    let config = Config::load("gateway.json").await?;
    info!("✅ Loaded configuration with {} routes", config.routes.len());

    // Create API Gateway
    let gateway = Arc::new(ApiGateway::new(config.clone()).await?);
    info!("✅ API Gateway created successfully");

    let make_service = Shared::new(service_fn(move |req| {
        info!("📥 Incoming request: {} {}", req.method(), req.uri());
        let gateway = gateway.clone();
        async move { 
            let result = gateway.handle_request(req).await;
            info!("📤 Request handled");
            result
        }
    }));

    let addr: SocketAddr = config.server.bind_address.parse()?;
    info!("🌐 Locci API Gateway listening on http://{}", addr);

    let server = Server::bind(&addr).serve(make_service);

    if let Err(e) = server.await {
        warn!("❌ Server error: {}", e);
    }

    Ok(())
}