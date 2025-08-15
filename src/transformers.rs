// src/transformers.rs
use hyper::header::HeaderName;
use hyper::{Body, Request, Response, Uri};
use std::collections::HashMap;
use tracing::debug;

pub struct RequestTransformer;

impl RequestTransformer {
    #[allow(dead_code)]
    pub fn transform_request(
        mut request: Request<Body>,
        add_headers: &Option<HashMap<String, String>>,
        remove_headers: &Option<Vec<String>>,
        modify_path: &Option<String>,
        add_query_params: &Option<HashMap<String, String>>,
    ) -> Request<Body> {
        // Add headers
        if let Some(headers_to_add) = add_headers {
            for (key, value) in headers_to_add {
                if let (Ok(header_name), Ok(header_value)) =
                    (key.parse::<HeaderName>(), value.parse())
                {
                    request.headers_mut().insert(header_name, header_value);
                    debug!("Added header: {} = {}", key, value);
                }
            }
        }

        // Remove headers
        if let Some(headers_to_remove) = remove_headers {
            for header in headers_to_remove {
                request.headers_mut().remove(header);
                debug!("Removed header: {}", header);
            }
        }

        // Modify path or add query parameters
        if modify_path.is_some() || add_query_params.is_some() {
            let uri = request.uri();
            let mut uri_parts = uri.clone().into_parts();

            // Modify path
            if let Some(new_path) = modify_path {
                uri_parts.path_and_query = Some(new_path.parse().unwrap());
            }

            // Add query parameters (simplified implementation)
            if let Some(query_params) = add_query_params {
                if !query_params.is_empty() {
                    let current_query = uri.query().unwrap_or("");
                    let mut new_query = current_query.to_string();

                    for (key, value) in query_params {
                        if !new_query.is_empty() {
                            new_query.push('&');
                        }
                        new_query.push_str(&format!("{}={}", key, value));
                    }

                    let path = uri.path();
                    let new_path_and_query = if new_query.is_empty() {
                        path.to_string()
                    } else {
                        format!("{}?{}", path, new_query)
                    };

                    uri_parts.path_and_query = Some(new_path_and_query.parse().unwrap());
                }
            }

            *request.uri_mut() = Uri::from_parts(uri_parts).unwrap();
        }

        request
    }
}

pub struct ResponseTransformer;

impl ResponseTransformer {
    #[allow(dead_code)]
    pub fn transform_response(
        mut response: Response<Body>,
        add_headers: &Option<HashMap<String, String>>,
        remove_headers: &Option<Vec<String>>,
    ) -> Response<Body> {
        // Add headers
        if let Some(headers_to_add) = add_headers {
            for (key, value) in headers_to_add {
                if let (Ok(header_name), Ok(header_value)) =
                    (key.parse::<HeaderName>(), value.parse())
                {
                    response.headers_mut().insert(header_name, header_value);
                    debug!("Added response header: {} = {}", key, value);
                }
            }
        }

        // Remove headers
        if let Some(headers_to_remove) = remove_headers {
            for header in headers_to_remove {
                response.headers_mut().remove(header);
                debug!("Removed response header: {}", header);
            }
        }

        response
    }
}
