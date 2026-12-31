//! Receiver sessions, cookies and login rate limiting.
//!
//! A receiver proves possession of the share token once (`POST /session`) and
//! receives an `HttpOnly` cookie holding a random [`SessionId`]. Sessions are
//! bound to the client IP, which limits the damage of a sniffed cookie on a
//! plain-HTTP LAN.

use crate::{redact::Redacted, util};
use governor::{clock::Clock, DefaultKeyedRateLimiter, Quota};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    net::IpAddr,
    num::NonZeroU32,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant, SystemTime},
};
use subtle::ConstantTimeEq;
use tokio_util::sync::CancellationToken;

/// Idle lifetime of a session.
pub const SESSION_IDLE_TTL: Duration = Duration::from_hours(12);
/// Login attempts allowed per IP per minute.
pub const LOGIN_ATTEMPTS_PER_MINUTE: u32 = 5;
/// Most receiver sessions open on one share at the same time.
pub const MAX_SESSIONS_PER_SHARE: usize = 64;

/// Why a session ended before it idled out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    /// The sender kicked this receiver.
    Kicked,
    /// The sender changed the password and signed everyone out.
    SignedOut,
    /// The whole share ended.
    ShareStopped,
}

impl SessionEnd {
    /// Wire name (`kicked`, `signed_out`, `share_stopped`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kicked => "kicked",
            Self::SignedOut => "signed_out",
            Self::ShareStopped => "share_stopped",
        }
    }
}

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
    /// Wall-clock open time (milliseconds since the Unix epoch), for display.
    pub opened_ms: i64,
    /// Child of the share's token: cancelled when this session is kicked or
    /// signed out (and when the share stops). Every transfer of the session
    /// streams under it.
    pub cancel: CancellationToken,
    /// Bytes delivered by this session's finished transfers.
    pub bytes_sent: Arc<AtomicU64>,
    end: Arc<OnceLock<SessionEnd>>,
}

impl Session {
    /// Why the session ended, once it has.
    #[must_use]
    pub fn end_reason(&self) -> Option<SessionEnd> {
        self.end.get().copied()
    }

    /// Bytes delivered by finished transfers.
    #[must_use]
    pub fn bytes_done(&self) -> u64 {
        self.bytes_sent.load(Ordering::Relaxed)
    }

    /// Adds the bytes of an ended transfer.
    pub fn add_bytes(&self, n: u64) {
        self.bytes_sent.fetch_add(n, Ordering::Relaxed);
    }

    fn finish(&self, why: SessionEnd) {
        let _ = self.end.set(why);
        self.cancel.cancel();
    }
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

    /// Opens a session for `share_id` bound to `ip`. `share_cancel` is the
    /// share's token; the session gets a child token of it.
    ///
    /// This does not enforce [`MAX_SESSIONS_PER_SHARE`]; receivers go through
    /// [`try_create`](Self::try_create).
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[allow(clippy::expect_used)]
    pub fn create(
        &self,
        share_id: &str,
        ip: IpAddr,
        user_agent: &str,
        share_cancel: &CancellationToken,
    ) -> Session {
        let session = Self::new_session(share_id, ip, user_agent, share_cancel);
        self.map
            .lock()
            .expect("session store lock poisoned")
            .insert(session.id.clone(), session.clone());
        session
    }

    /// Like [`create`](Self::create), but refuses (`None`) when the share
    /// already has `cap` open sessions. Sessions idle longer than
    /// [`SESSION_IDLE_TTL`] are dropped first, so a cap reached by abandoned
    /// sessions frees itself.
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn try_create(
        &self,
        share_id: &str,
        ip: IpAddr,
        user_agent: &str,
        share_cancel: &CancellationToken,
        cap: usize,
    ) -> Option<Session> {
        let mut map = self.map.lock().expect("session store lock poisoned");
        let now = Instant::now();
        map.retain(|_, s| now.duration_since(s.last_seen) <= SESSION_IDLE_TTL);
        if map.values().filter(|s| s.share_id == share_id).count() >= cap {
            return None;
        }
        let session = Self::new_session(share_id, ip, user_agent, share_cancel);
        map.insert(session.id.clone(), session.clone());
        Some(session)
    }

    fn new_session(
        share_id: &str,
        ip: IpAddr,
        user_agent: &str,
        share_cancel: &CancellationToken,
    ) -> Session {
        let now = Instant::now();
        Session {
            id: util::random_token_128(),
            share_id: share_id.to_string(),
            ip: canonical_ip(ip),
            user_agent: user_agent.chars().take(120).collect(),
            created_at: now,
            last_seen: now,
            opened_ms: util::unix_ms(SystemTime::now()),
            cancel: share_cancel.child_token(),
            bytes_sent: Arc::new(AtomicU64::new(0)),
            end: Arc::new(OnceLock::new()),
        }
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

    /// Ends one session (kick): removes it, cancels its transfers and returns it.
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[allow(clippy::expect_used)]
    pub fn kick(&self, id: &str) -> Option<Session> {
        let session = self
            .map
            .lock()
            .expect("session store lock poisoned")
            .remove(id)?;
        session.finish(SessionEnd::Kicked);
        Some(session)
    }

    /// Ends every session of a share for `why` and returns them. Their
    /// transfers are cancelled.
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[allow(clippy::expect_used)]
    pub fn end_share(&self, share_id: &str, why: SessionEnd) -> Vec<Session> {
        let mut map = self.map.lock().expect("session store lock poisoned");
        let ids: Vec<String> = map
            .values()
            .filter(|s| s.share_id == share_id)
            .map(|s| s.id.clone())
            .collect();
        let ended: Vec<Session> = ids.iter().filter_map(|id| map.remove(id)).collect();
        drop(map);
        for session in &ended {
            session.finish(why);
        }
        ended
    }

    /// Looks a session up by id (does not refresh `last_seen`).
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn get(&self, id: &str) -> Option<Session> {
        self.map
            .lock()
            .expect("session store lock poisoned")
            .get(id)
            .cloned()
    }

    /// The open sessions of a share, oldest first.
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn list_share(&self, share_id: &str) -> Vec<Session> {
        let mut v: Vec<Session> = self
            .map
            .lock()
            .expect("session store lock poisoned")
            .values()
            .filter(|s| s.share_id == share_id)
            .cloned()
            .collect();
        v.sort_by_key(|s| s.created_at);
        v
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

/// Name of the admin dashboard cookie.
pub const ADMIN_COOKIE: &str = "ad_admin";

/// Authentication of the loopback admin dashboard.
///
/// A 128-bit token, generated per process and handed to the sender's browser
/// in the URL fragment, is exchanged once (`POST /admin/api/session`) for a
/// random cookie value. Only the cookie value authenticates later requests.
#[derive(Debug)]
pub struct AdminAuth {
    token_hash: [u8; 32],
    cookies: Mutex<std::collections::HashSet<String>>,
}

impl AdminAuth {
    /// Authentication for `token` (kept only as a SHA-256 hash).
    #[must_use]
    pub fn new(token: &str) -> Self {
        Self {
            token_hash: Sha256::digest(token.as_bytes()).into(),
            cookies: Mutex::new(std::collections::HashSet::new()),
        }
    }

    /// Generates a fresh admin token and the matching authenticator.
    #[must_use]
    pub fn generate() -> (Self, Redacted<String>) {
        let token = util::random_token_128();
        (Self::new(&token), Redacted::new(token))
    }

    /// Constant-time token check.
    #[must_use]
    pub fn check_token(&self, candidate: &str) -> bool {
        let hash: [u8; 32] = Sha256::digest(candidate.as_bytes()).into();
        hash.ct_eq(&self.token_hash).into()
    }

    /// Issues a new cookie value (at most 16 are kept; the oldest are dropped).
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[allow(clippy::expect_used)]
    pub fn issue_cookie(&self) -> String {
        let value = util::random_token_128();
        let mut set = self.cookies.lock().expect("admin cookie lock poisoned");
        if set.len() >= 16 {
            set.clear();
        }
        set.insert(value.clone());
        value
    }

    /// True if `value` was issued by [`issue_cookie`](Self::issue_cookie).
    ///
    /// # Panics
    /// If the lock is poisoned by a panic in another thread.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn check_cookie(&self, value: &str) -> bool {
        self.cookies
            .lock()
            .expect("admin cookie lock poisoned")
            .contains(value)
    }
}

/// Extracts the admin cookie value from a `Cookie` header.
#[must_use]
pub fn admin_cookie_from_header(header: &str) -> Option<&str> {
    header.split(';').find_map(|pair| {
        let (name, value) = pair.trim().split_once('=')?;
        (name == ADMIN_COOKIE).then_some(value)
    })
}

/// `Set-Cookie` value of the admin cookie (`Path=/admin`, never sent to the LAN API).
#[must_use]
pub fn admin_set_cookie(value: &str) -> String {
    format!("{ADMIN_COOKIE}={value}; HttpOnly; SameSite=Strict; Path=/admin")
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

/// Extracts the session id from an `Authorization: Bearer <id>` header value.
#[must_use]
pub fn session_from_bearer_header(header: &str) -> Option<&str> {
    let (scheme, value) = header.trim().split_once(' ')?;
    let value = value.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !value.is_empty()).then_some(value)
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
    fn bearer_header_parsing() {
        assert_eq!(session_from_bearer_header("Bearer abc"), Some("abc"));
        assert_eq!(session_from_bearer_header("bearer  abc "), Some("abc"));
        assert_eq!(session_from_bearer_header("Basic abc"), None);
        assert_eq!(session_from_bearer_header("Bearer "), None);
        assert_eq!(session_from_bearer_header("Bearer"), None);
    }

    #[test]
    fn session_is_bound_to_share_and_ip() {
        let store = Sessions::new();
        let root = CancellationToken::new();
        let s = store.create("abc", ip("192.168.1.5"), "Chrome", &root);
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
        assert_eq!(store.end_share("abc", SessionEnd::ShareStopped).len(), 1);
        assert!(store.is_empty());
        assert!(s.cancel.is_cancelled());
        assert_eq!(s.end_reason(), Some(SessionEnd::ShareStopped));
    }

    #[test]
    fn v4_mapped_addresses_match_plain_v4() {
        let store = Sessions::new();
        let s = store.create("abc", ip("192.168.1.5"), "x", &CancellationToken::new());
        assert!(store
            .validate(&s.id, "abc", ip("::ffff:192.168.1.5"))
            .is_some());
    }

    #[test]
    fn user_agent_is_truncated() {
        let store = Sessions::new();
        let s = store.create(
            "abc",
            ip("10.0.0.1"),
            &"x".repeat(500),
            &CancellationToken::new(),
        );
        assert_eq!(s.user_agent.len(), 120);
    }

    #[test]
    fn admin_token_is_exchanged_for_a_separate_cookie() {
        let (auth, token) = AdminAuth::generate();
        assert!(auth.check_token(token.expose()));
        assert!(!auth.check_token("wrong"));
        let cookie = auth.issue_cookie();
        assert_ne!(&cookie, token.expose(), "the cookie is not the token");
        assert!(auth.check_cookie(&cookie));
        assert!(
            !auth.check_cookie(token.expose()),
            "the token is not a cookie"
        );
        assert!(!auth.check_cookie("bogus"));
        let header = format!("theme=dark; {ADMIN_COOKIE}={cookie}");
        assert_eq!(admin_cookie_from_header(&header), Some(cookie.as_str()));
        let set = admin_set_cookie(&cookie);
        assert!(set.contains("HttpOnly") && set.contains("SameSite=Strict"));
        assert!(set.contains("Path=/admin"));
    }

    #[test]
    fn kick_cancels_only_that_session() {
        let store = Sessions::new();
        let share = CancellationToken::new();
        let a = store.create("abc", ip("10.0.0.1"), "a", &share);
        let b = store.create("abc", ip("10.0.0.2"), "b", &share);
        let kicked = store.kick(&a.id).unwrap();
        assert_eq!(kicked.end_reason(), Some(SessionEnd::Kicked));
        assert!(a.cancel.is_cancelled());
        assert!(!b.cancel.is_cancelled());
        assert!(!share.is_cancelled());
        assert!(store.validate(&a.id, "abc", ip("10.0.0.1")).is_none());
        assert!(store.validate(&b.id, "abc", ip("10.0.0.2")).is_some());
        assert!(store.kick(&a.id).is_none(), "already gone");
        share.cancel();
        assert!(b.cancel.is_cancelled(), "share stop reaches every session");
    }

    #[test]
    fn the_session_cap_is_per_share_and_frees_up_when_sessions_end() {
        let store = Sessions::new();
        let root = CancellationToken::new();
        let a = ip("192.168.1.5");
        let mut open = Vec::new();
        for _ in 0..3 {
            open.push(
                store
                    .try_create("a", a, "UA", &root, 3)
                    .expect("under the cap"),
            );
        }
        assert!(
            store.try_create("a", a, "UA", &root, 3).is_none(),
            "cap reached"
        );
        // another share is unaffected
        assert!(store.try_create("b", a, "UA", &root, 3).is_some());
        // ending a session makes room again
        store.kick(&open[0].id);
        assert!(store.try_create("a", a, "UA", &root, 3).is_some());
        assert!(store.try_create("a", a, "UA", &root, 3).is_none());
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
