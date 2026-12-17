//! Shared HTTP helpers: client construction and retry on transient failures.

use ghostwright_core::{Error, Result};
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use std::time::Duration;

pub fn client() -> Client {
    Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .user_agent(concat!("ghostwright/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("reqwest client")
}

fn retryable(s: StatusCode) -> bool {
    s == StatusCode::TOO_MANY_REQUESTS || s == StatusCode::REQUEST_TIMEOUT || s.is_server_error()
}

/// Send, retrying 429/5xx and connection errors up to 3 times (only before any body is consumed).
pub async fn send(req: RequestBuilder, provider: &str) -> Result<Response> {
    let mut delay = Duration::from_millis(400);
    for attempt in 0..4 {
        let this = req
            .try_clone()
            .ok_or_else(|| Error::model("request body is not cloneable"))?;
        match this.send().await {
            Ok(resp) if resp.status().is_success() => return Ok(resp),
            Ok(resp) => {
                let status = resp.status();
                if retryable(status) && attempt < 3 {
                    let wait = resp
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.parse::<u64>().ok())
                        .map_or(delay, |s| Duration::from_secs(s.min(20)));
                    tokio::time::sleep(wait).await;
                    delay *= 2;
                    continue;
                }
                let body = resp.text().await.unwrap_or_default();
                let body: String = body.chars().take(600).collect();
                return Err(Error::model(format!(
                    "{provider} returned {status}: {body}"
                )));
            }
            Err(e) if attempt < 3 && (e.is_connect() || e.is_timeout()) => {
                tokio::time::sleep(delay).await;
                delay *= 2;
            }
            Err(e) => return Err(Error::model(format!("{provider} request failed: {e}"))),
        }
    }
    Err(Error::model(format!("{provider}: retries exhausted")))
}
