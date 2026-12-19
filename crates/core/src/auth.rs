//! Receiver sessions, cookies and login rate limiting.
//!
//! A receiver proves possession of the share token once (`POST /session`) and
//! receives an `HttpOnly` cookie holding a random [`SessionId`]. Sessions are
//! bound to the client IP, which limits the damage of a sniffed cookie on a
//! plain-HTTP LAN.

use crate::util;
use governor::{clock::Clock, DefaultKeyedRateLimiter, Quota};
use std::{
    collections::HashMap,
    net::IpAddr,
    num::NonZeroU32,
    sync::Mutex,
    time::{Duration, Instant},
};

/// Idle lifetime of a session.
pub const SESSION_IDLE_TTL: Duration = Duration::from_hours(12);
/// Login attempts allowed per IP per minute.
pub const LOGIN_ATTEMPTS_PER_MINUTE: u32 = 5;

/// An authenticated receiver session.
#[derive(Debug, Clone)]
pub struct Session {
    /// Random 128-bit identifier (the cookie value).
    pub id: String,
    /// Share this session belongs to.
    pub share_id: String,
    /// Client address the session is bound to.
    pub ip: IpAddr,
    /// Shortened `User-Agent`, for the sender's receiver list.
    pub user_agent: String,
    /// When the session was opened.
    pub created_at: Instant,
    /// Last request time.
    pub last_seen: Instant,
}

/// Maps v4-mapped IPv6 addresses to plain IPv4 so comparisons are stable.
#[must_use]
pub fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 @ IpAddr::V4(_) => v4,
    }
}

/// In-memory session store.
#[derive(Debug, Default)]
pub struct Sessions {
    map: Mutex<HashMap<String, Session>>,
}

impl Sessions {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens a session for `share_id` bound to `ip`.
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[allow(clippy::expect_used)]
    pub fn create(&self, share_id: &str, ip: IpAddr, user_agent: &str) -> Session {
        let now = Instant::now();
        let session = Session {
            id: util::random_token_128(),
            share_id: share_id.to_string(),
            ip: canonical_ip(ip),
            user_agent: user_agent.chars().take(120).collect(),
            created_at: now,
            last_seen: now,
        };
        self.map
            .lock()
            .expect("session store lock poisoned")
            .insert(session.id.clone(), session.clone());
        session
    }

    /// Returns the session if `id` belongs to `share_id`, was opened from
    /// `ip`, and has not idled out. Refreshes `last_seen`.
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn validate(&self, id: &str, share_id: &str, ip: IpAddr) -> Option<Session> {
        let mut map = self.map.lock().expect("session store lock poisoned");
        let now = Instant::now();
        let session = map.get_mut(id)?;
        if now.duration_since(session.last_seen) > SESSION_IDLE_TTL {
            map.remove(id);
            return None;
        }
        if session.share_id != share_id || session.ip != canonical_ip(ip) {
            return None;
        }
        session.last_seen = now;
        Some(session.clone())
    }

    /// Drops every session of a share (share stopped or removed) and returns
    /// the ids of the sessions that were open.
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[allow(clippy::expect_used)]
    pub fn drop_share(&self, share_id: &str) -> Vec<String> {
        let mut map = self.map.lock().expect("session store lock poisoned");
        let ids: Vec<String> = map
            .values()
            .filter(|s| s.share_id == share_id)
            .map(|s| s.id.clone())
            .collect();
        map.retain(|_, s| s.share_id != share_id);
        ids
    }

    /// Number of open sessions.
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn len(&self) -> usize {
        self.map.lock().expect("session store lock poisoned").len()
    }

    /// True if no sessions are open.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Per-IP limiter for login attempts.
#[derive(Debug)]
pub struct LoginLimiter {
    inner: DefaultKeyedRateLimiter<IpAddr>,
}

impl LoginLimiter {
    /// 5 attempts per minute per IP, burst 5.
    #[must_use]
    pub fn new() -> Self {
        Self::with_per_minute(LOGIN_ATTEMPTS_PER_MINUTE)
    }

    /// `per_minute` attempts per minute per IP (clamped to 1..=10 000), same burst.
    ///
    /// # Panics
    /// Never: the clamped quota is non-zero.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn with_per_minute(per_minute: u32) -> Self {
        let n = NonZeroU32::new(per_minute.clamp(1, 10_000)).expect("non-zero quota");
        Self {
            inner: DefaultKeyedRateLimiter::keyed(Quota::per_minute(n).allow_burst(n)),
        }
    }

    /// Records an attempt. `Err(retry_after)` when the IP is over its quota.
    ///
    /// # Errors
    /// The time to wait before the next attempt is allowed.
    pub fn check(&self, ip: IpAddr) -> Result<(), Duration> {
        self.inner
            .check_key(&canonical_ip(ip))
            .map_err(|not_until| {
                not_until
                    .wait_time_from(governor::clock::DefaultClock::default().now())
                    .max(Duration::from_secs(1))
            })
    }
}

impl Default for LoginLimiter {
    fn default() -> Self {
        Self::new()
    }
}

/// Name of the session cookie for a share.
#[must_use]
pub fn cookie_name(share_id: &str) -> String {
    format!("ad_sid_{share_id}")
}

/// Builds the `Set-Cookie` value for a new session.
#[must_use]
pub fn set_cookie_value(share_id: &str, session_id: &str, secure: bool) -> String {
    format!(
        "{}={session_id}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{}",
        cookie_name(share_id),
        SESSION_IDLE_TTL.as_secs(),
        if secure { "; Secure" } else { "" }
    )
}

/// Extracts the session id for `share_id` from a `Cookie` header value.
#[must_use]
pub fn session_from_cookie_header<'a>(header: &'a str, share_id: &str) -> Option<&'a str> {
    let wanted = cookie_name(share_id);
    header.split(';').find_map(|pair| {
        let (name, value) = pair.trim().split_once('=')?;
        (name == wanted).then_some(value)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn session_is_bound_to_share_and_ip() {
        let store = Sessions::new();
        let s = store.create("abc", ip("192.168.1.5"), "Chrome");
        assert!(store.validate(&s.id, "abc", ip("192.168.1.5")).is_some());
        assert!(
            store.validate(&s.id, "abc", ip("192.168.1.6")).is_none(),
            "different IP"
        );
        assert!(
            store.validate(&s.id, "other", ip("192.168.1.5")).is_none(),
            "different share"
        );
        assert!(store.validate("bogus", "abc", ip("192.168.1.5")).is_none());
        store.drop_share("abc");
        assert!(store.is_empty());
    }

    #[test]
    fn v4_mapped_addresses_match_plain_v4() {
        let store = Sessions::new();
        let s = store.create("abc", ip("192.168.1.5"), "x");
        assert!(store
            .validate(&s.id, "abc", ip("::ffff:192.168.1.5"))
            .is_some());
    }

    #[test]
    fn user_agent_is_truncated() {
        let store = Sessions::new();
        let s = store.create("abc", ip("10.0.0.1"), &"x".repeat(500));
        assert_eq!(s.user_agent.len(), 120);
    }

    #[test]
    fn limiter_allows_five_then_blocks() {
        let limiter = LoginLimiter::new();
        let a = ip("192.168.1.5");
        for _ in 0..5 {
            assert!(limiter.check(a).is_ok());
        }
        let wait = limiter.check(a).unwrap_err();
        assert!(wait >= Duration::from_secs(1));
        // another client is unaffected
        assert!(limiter.check(ip("192.168.1.6")).is_ok());
    }

    #[test]
    fn cookie_round_trip() {
        let set = set_cookie_value("abc", "SESSION", false);
        assert!(set.contains("HttpOnly") && set.contains("SameSite=Strict"));
        assert!(!set.contains("Secure"));
        assert!(set_cookie_value("abc", "S", true).contains("; Secure"));
        let header = "theme=dark; ad_sid_abc=SESSION; ad_sid_zzz=OTHER";
        assert_eq!(session_from_cookie_header(header, "abc"), Some("SESSION"));
        assert_eq!(session_from_cookie_header(header, "zzz"), Some("OTHER"));
        assert_eq!(session_from_cookie_header(header, "nope"), None);
    }
}
