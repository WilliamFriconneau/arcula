// SPDX-License-Identifier: AGPL-3.0-only
//! Per-client request limits for traffic that reaches the server through a proxy.
//!
//! The client is the address the reverse proxy reports (`CF-Connecting-IP`, else the
//! first `X-Forwarded-For` entry). Local and private clients (agents, the LAN, the tailnet)
//! are never limited. Fixed one-minute windows: simple, bounded in memory, enough to stop
//! password guessing and floods.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use axum::{
    extract::{connect_info::ConnectInfo, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};

const GENERAL_PER_MINUTE: u32 = 600;
const AUTH_PER_MINUTE: u32 = 20;
const MAX_TRACKED: usize = 20_000;
/// Failed sign-ins from one client before it is blocked, and for how long.
const FAILURES_BEFORE_BLOCK: u32 = 10;
const FAILURE_WINDOW_SECONDS: i64 = 900;

#[derive(Default)]
pub struct RateLimiter {
    general: Mutex<HashMap<IpAddr, (i64, u32)>>,
    auth: Mutex<HashMap<IpAddr, (i64, u32)>>,
    /// Failed sign-ins: first failure of the window and count.
    failures: Mutex<HashMap<IpAddr, (i64, u32)>>,
}

fn is_local(ip: IpAddr) -> bool {
    crate::site::is_private(ip)
}

/// The client to limit, or `None` when the request is local and must not be limited.
pub fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> Option<IpAddr> {
    let peer = peer?.ip();
    if !is_local(peer) {
        return Some(peer);
    }
    let reported = headers
        .get("cf-connecting-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .and_then(|v| v.parse::<IpAddr>().ok())
        .or_else(|| {
            headers
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(',').next())
                .map(str::trim)
                .and_then(|v| v.parse::<IpAddr>().ok())
        })?;
    if is_local(reported) {
        None
    } else {
        Some(reported)
    }
}

fn sensitive(path: &str) -> bool {
    ["/login", "/authorize", "/token", "/register", "/recover", "/signup", "/invite", "/join", "/auth/loculus"]
        .iter()
        .any(|prefix| path == *prefix || path.starts_with(&format!("{prefix}/")))
}

impl RateLimiter {
    fn hit(map: &Mutex<HashMap<IpAddr, (i64, u32)>>, ip: IpAddr, limit: u32, now: i64) -> Option<i64> {
        let Ok(mut map) = map.lock() else { return None };
        if map.len() > MAX_TRACKED {
            map.retain(|_, (start, _)| now - *start < 60);
        }
        let entry = map.entry(ip).or_insert((now, 0));
        if now - entry.0 >= 60 {
            *entry = (now, 0);
        }
        entry.1 += 1;
        if entry.1 > limit {
            Some((60 - (now - entry.0)).max(1))
        } else {
            None
        }
    }

    /// A client that failed to sign in too often is blocked for the rest of the window,
    /// whatever the account it tried (the per-account limit stays in the handlers).
    pub fn blocked(&self, ip: IpAddr, now: i64) -> Option<i64> {
        let map = self.failures.lock().ok()?;
        let (start, count) = *map.get(&ip)?;
        if count >= FAILURES_BEFORE_BLOCK && now - start < FAILURE_WINDOW_SECONDS {
            Some(FAILURE_WINDOW_SECONDS - (now - start))
        } else {
            None
        }
    }

    pub fn record_failure(&self, ip: IpAddr, now: i64) {
        let Ok(mut map) = self.failures.lock() else { return };
        if map.len() > MAX_TRACKED {
            map.retain(|_, (start, _)| now - *start < FAILURE_WINDOW_SECONDS);
        }
        let entry = map.entry(ip).or_insert((now, 0));
        if now - entry.0 >= FAILURE_WINDOW_SECONDS {
            *entry = (now, 0);
        }
        entry.1 += 1;
    }

    /// `Some(seconds to wait)` when this request goes over a limit.
    pub fn check(&self, ip: IpAddr, path: &str, now: i64) -> Option<i64> {
        if sensitive(path) {
            if let Some(wait) = Self::hit(&self.auth, ip, AUTH_PER_MINUTE, now) {
                return Some(wait);
            }
        }
        Self::hit(&self.general, ip, GENERAL_PER_MINUTE, now)
    }
}

pub async fn middleware(State(limiter): State<Arc<RateLimiter>>, request: Request, next: Next) -> Response {
    let peer = request.extensions().get::<ConnectInfo<SocketAddr>>().map(|info| info.0);
    let path = request.uri().path().to_string();
    let is_post = request.method() == axum::http::Method::POST;
    let client = if path == "/healthz" { None } else { client_ip(request.headers(), peer) };
    if let Some(ip) = client {
        let now = arcula_core::now();
        let wait = limiter.blocked(ip, now).or_else(|| limiter.check(ip, &path, now));
        if let Some(wait) = wait {
            let mut response = (StatusCode::TOO_MANY_REQUESTS, "Trop de requêtes : réessayez plus tard.").into_response();
            if let Ok(value) = HeaderValue::from_str(&wait.to_string()) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
            return response;
        }
    }
    let response = next.run(request).await;
    if let Some(ip) = client {
        if is_post
            && sensitive(&path)
            && matches!(response.status(), StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
        {
            limiter.record_failure(ip, arcula_core::now());
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(
                axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    #[test]
    fn local_clients_are_never_limited_and_proxied_ones_use_the_reported_address() {
        let proxy = SocketAddr::from(([172, 27, 0, 2], 5000));
        let lan = std::net::Ipv4Addr::new(192, 168, 1, 9).to_string();
        let inner = std::net::Ipv4Addr::new(10, 0, 0, 1).to_string();
        let proxy_ip = std::net::Ipv4Addr::new(172, 27, 0, 2).to_string();
        assert_eq!(client_ip(&headers(&[]), Some(proxy)), None);
        assert_eq!(client_ip(&headers(&[("x-forwarded-for", lan.as_str())]), Some(proxy)), None);
        let reported = client_ip(&headers(&[("x-forwarded-for", format!("203.0.113.7, {inner}").as_str())]), Some(proxy));
        assert_eq!(reported, Some("203.0.113.7".parse().unwrap()));
        let cf = client_ip(
            &headers(&[("cf-connecting-ip", "198.51.100.4"), ("x-forwarded-for", proxy_ip.as_str())]),
            Some(proxy),
        );
        assert_eq!(cf, Some("198.51.100.4".parse().unwrap()));
        let direct: SocketAddr = "203.0.113.50:4000".parse().unwrap();
        assert_eq!(client_ip(&headers(&[("x-forwarded-for", inner.as_str())]), Some(direct)), Some(direct.ip()));
    }

    #[test]
    fn ten_failed_sign_ins_block_the_client_for_fifteen_minutes() {
        let limiter = RateLimiter::default();
        let ip: IpAddr = "203.0.113.9".parse().unwrap();
        for _ in 0..FAILURES_BEFORE_BLOCK {
            assert!(limiter.blocked(ip, 5000).is_none());
            limiter.record_failure(ip, 5000);
        }
        assert!(limiter.blocked(ip, 5100).is_some());
        assert!(limiter.blocked(ip, 5000 + FAILURE_WINDOW_SECONDS).is_none());
        let other: IpAddr = "203.0.113.10".parse().unwrap();
        assert!(limiter.blocked(other, 5100).is_none());
    }

    #[test]
    fn sign_in_paths_have_a_tighter_limit_and_windows_reset() {
        let limiter = RateLimiter::default();
        let ip: IpAddr = "203.0.113.7".parse().unwrap();
        for _ in 0..AUTH_PER_MINUTE {
            assert!(limiter.check(ip, "/login", 1000).is_none());
        }
        assert!(limiter.check(ip, "/login", 1001).is_some());
        assert!(limiter.check(ip, "/app/search", 1001).is_none(), "other pages keep their own budget");
        assert!(limiter.check(ip, "/login", 1061).is_none(), "a new minute resets the count");
        let other: IpAddr = "203.0.113.8".parse().unwrap();
        assert!(limiter.check(other, "/login", 1001).is_none());
    }
}
