//! HTTP access to one share: session, manifest, ranged file reads, hashes.

use crate::{
    error::GetError,
    pin::{self, Trust},
    url::ShareUrl,
};
use alchemydrop_core::redact::Redacted;
use reqwest::{
    header::{HeaderName, HeaderValue, AUTHORIZATION, RETRY_AFTER, SET_COOKIE},
    redirect, Client, Response, StatusCode, Url,
};
use serde::Deserialize;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, RwLock,
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

/// No bytes for this long on a connection means it is dead.
const READ_TIMEOUT: Duration = Duration::from_mins(1);
/// Longest manifest line accepted (a defence against a hostile sender).
const MAX_MANIFEST_LINE: usize = 64 * 1024;

/// Why a request failed.
#[derive(Debug)]
pub enum ReqError {
    /// Stop the whole run.
    Fatal(GetError),
    /// Worth retrying (network trouble, busy server).
    Transient(String),
}

impl ReqError {
    pub(crate) fn into_get_error(self) -> GetError {
        match self {
            Self::Fatal(e) => e,
            Self::Transient(m) => GetError::Runtime(m),
        }
    }
}

/// One entry of the NDJSON manifest, as the sender claims it.
#[derive(Debug, Clone, Deserialize)]
pub struct ManifestEntry {
    /// Virtual path.
    pub vpath: String,
    /// `file` or `dir` (anything else is refused).
    pub kind: String,
    /// Size in bytes (files).
    #[serde(default)]
    pub size: Option<u64>,
    /// Modification time, ms since the Unix epoch.
    #[serde(default)]
    pub mtime_ms: i64,
    /// Strong `ETag` (files).
    #[serde(default)]
    pub etag: Option<String>,
    /// SHA-256 when the sender already knows it (files).
    #[serde(default)]
    pub sha256: Option<String>,
}

#[derive(Deserialize)]
struct HashBody {
    sha256: Option<String>,
}

#[derive(Deserialize)]
struct InfoBody {
    share_id: Option<String>,
}

struct Session {
    sid: Redacted<String>,
    generation: u64,
}

/// Connection to one share.
pub struct Api {
    client: Client,
    url: ShareUrl,
    password: Option<Redacted<String>>,
    session: RwLock<Session>,
    relogin: tokio::sync::Mutex<()>,
    generation: AtomicU64,
    mismatch: Arc<AtomicBool>,
}

fn transport(e: reqwest::Error) -> String {
    e.without_url().to_string()
}

impl Api {
    /// Builds the client (pinned TLS for `https`) and opens a session.
    ///
    /// # Errors
    /// [`GetError::PinMismatch`], [`GetError::PasswordRequired`], [`GetError::Auth`] or a runtime error.
    pub async fn connect(
        url: ShareUrl,
        trust: Option<Trust>,
        parallel: usize,
        password: Option<Redacted<String>>,
    ) -> Result<Arc<Self>, GetError> {
        let mismatch = Arc::new(AtomicBool::new(false));
        let mut builder = Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .http1_only()
            .tcp_nodelay(true)
            .tcp_keepalive(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(READ_TIMEOUT)
            .pool_max_idle_per_host(parallel.max(1))
            .pool_idle_timeout(Duration::from_secs(30))
            .user_agent(concat!("alchemydrop-get/", env!("CARGO_PKG_VERSION")));
        let mut flag = Arc::clone(&mismatch);
        if url.is_https() {
            let trust = trust.ok_or_else(|| {
                GetError::Usage("internal error: HTTPS without a trust decision".into())
            })?;
            let (config, f) = pin::client_config(trust)
                .map_err(|e| GetError::Runtime(format!("TLS setup failed: {e}")))?;
            flag = f;
            builder = builder.tls_backend_preconfigured(config);
        } else {
            // No TLS is involved: do not let reqwest load system roots (see the doc).
            let config = pin::plain_http_config()
                .map_err(|e| GetError::Runtime(format!("TLS setup failed: {e}")))?;
            builder = builder.tls_backend_preconfigured(config);
        }
        let client = builder.build().map_err(|e| {
            GetError::Runtime(format!(
                "could not create the HTTP client: {}",
                transport(e)
            ))
        })?;
        let api = Self {
            client,
            url,
            password,
            session: RwLock::new(Session {
                sid: Redacted::new(String::new()),
                generation: 0,
            }),
            relogin: tokio::sync::Mutex::new(()),
            generation: AtomicU64::new(0),
            mismatch: flag,
        };
        let sid = api.open_session().await?;
        api.set_session(sid);
        Ok(Arc::new(api))
    }

    fn set_session(&self, sid: String) {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        *self
            .session
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Session {
            sid: Redacted::new(sid),
            generation,
        };
    }

    fn bearer(&self) -> (HeaderValue, u64) {
        let g = self
            .session
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut v = HeaderValue::from_str(&format!("Bearer {}", g.sid.expose()))
            .unwrap_or_else(|_| HeaderValue::from_static("Bearer"));
        v.set_sensitive(true);
        (v, g.generation)
    }

    /// The URL this share lives at.
    #[must_use]
    pub fn share_url(&self) -> &ShareUrl {
        &self.url
    }

    /// True once the TLS verifier has rejected the server's certificate.
    #[must_use]
    pub fn pin_mismatch(&self) -> bool {
        self.mismatch.load(Ordering::SeqCst)
    }

    fn pin_error(&self) -> Option<GetError> {
        self.mismatch
            .load(Ordering::SeqCst)
            .then_some(GetError::PinMismatch)
    }

    /// `POST /session`; returns the session id.
    async fn open_session(&self) -> Result<String, GetError> {
        let mut body = serde_json::json!({ "token": self.url.token.expose() });
        if let Some(p) = &self.password {
            body["password"] = serde_json::Value::String(p.expose().clone());
        }
        let res = self
            .client
            .post(self.url.api("session"))
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                self.pin_error().unwrap_or_else(|| {
                    GetError::Runtime(format!(
                        "could not reach the sender at {}: {}",
                        self.url.origin,
                        transport(e)
                    ))
                })
            })?;
        let status = res.status();
        match status {
            StatusCode::NO_CONTENT | StatusCode::OK => {}
            StatusCode::NOT_FOUND => return Err(GetError::Auth(
                "the sender does not know this share or token (stopped, expired or mistyped link)"
                    .into(),
            )),
            StatusCode::UNAUTHORIZED => {
                let code = error_code(res).await;
                return Err(if code == "password_required" {
                    GetError::PasswordRequired
                } else {
                    GetError::Auth("wrong password".into())
                });
            }
            StatusCode::TOO_MANY_REQUESTS => {
                let wait = retry_after(&res).unwrap_or(Duration::from_mins(1));
                return Err(GetError::Auth(format!(
                    "too many sign-in attempts; try again in {} s",
                    wait.as_secs()
                )));
            }
            other => {
                return Err(GetError::Runtime(format!(
                    "the sender answered the sign-in with {other}"
                )))
            }
        }
        let cookie_name = alchemydrop_core::auth::cookie_name(&self.url.share_id);
        res.headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|c| {
                let pair = c.split(';').next()?;
                let (name, value) = pair.split_once('=')?;
                (name.trim() == cookie_name).then(|| value.trim().to_string())
            })
            .filter(|s| !s.is_empty())
            .ok_or_else(|| GetError::Runtime("the sender did not return a session".into()))
    }

    /// Signs in again after the session was lost, unless another task already did.
    async fn relogin(&self, seen_generation: u64) -> Result<(), GetError> {
        let _guard = self.relogin.lock().await;
        if self.generation.load(Ordering::SeqCst) != seen_generation {
            return Ok(());
        }
        let sid = self.open_session().await.map_err(|e| match e {
            GetError::Auth(_) | GetError::PasswordRequired => GetError::Auth(
                "the sender no longer accepts this link (sharing stopped, expired or kicked)"
                    .into(),
            ),
            other => other,
        })?;
        self.set_session(sid);
        Ok(())
    }

    /// Is our session still valid? (`/info` only reveals the roots to signed-in clients.)
    async fn session_alive(&self) -> Result<bool, ReqError> {
        let (auth, _) = self.bearer();
        let res = self
            .client
            .get(self.url.api("info"))
            .header(AUTHORIZATION, auth)
            .send()
            .await
            .map_err(|e| self.classify(&e))?;
        if res.status() != StatusCode::OK {
            return Ok(false);
        }
        let body: InfoBody = res
            .json()
            .await
            .map_err(|e| ReqError::Transient(transport(e)))?;
        Ok(body.share_id.is_some())
    }

    fn classify(&self, e: &reqwest::Error) -> ReqError {
        match self.pin_error() {
            Some(p) => ReqError::Fatal(p),
            None => ReqError::Transient(
                e.to_string()
                    .replace(e.url().map_or("", Url::as_str), "<url>"),
            ),
        }
    }

    /// `GET url` with the session and extra headers. A `404` is double-checked:
    /// if the session was lost the client signs in again and retries once.
    ///
    /// # Errors
    /// [`ReqError`]; HTTP error statuses are returned as responses.
    pub async fn get(
        &self,
        url: Url,
        headers: &[(HeaderName, String)],
    ) -> Result<Response, ReqError> {
        let mut relogged = false;
        loop {
            let (auth, generation) = self.bearer();
            let mut req = self.client.get(url.clone()).header(AUTHORIZATION, auth);
            for (name, value) in headers {
                req = req.header(name.clone(), value.as_str());
            }
            let res = req.send().await.map_err(|e| self.classify(&e))?;
            if res.status() == StatusCode::NOT_FOUND && !relogged && !self.session_alive().await? {
                relogged = true;
                self.relogin(generation).await.map_err(ReqError::Fatal)?;
                continue;
            }
            return Ok(res);
        }
    }

    /// `GET /manifest?path=…` as a line reader.
    ///
    /// # Errors
    /// [`ReqError`]; a `404` becomes a fatal "path not found" error.
    pub async fn manifest(&self, vpath: &str) -> Result<ManifestReader, ReqError> {
        let mut url = self.url.api("manifest");
        url.query_pairs_mut().append_pair("path", vpath);
        let res = self.get(url, &[]).await?;
        match res.status() {
            StatusCode::OK => Ok(ManifestReader {
                res,
                buf: Vec::new(),
                done: false,
            }),
            StatusCode::NOT_FOUND => Err(ReqError::Fatal(GetError::Usage(format!(
                "nothing is shared at '{vpath}'"
            )))),
            StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS => Err(
                ReqError::Transient(format!("the sender is busy ({})", res.status())),
            ),
            other => Err(ReqError::Transient(format!(
                "the manifest request failed with {other}"
            ))),
        }
    }

    /// The sender's SHA-256 of a file (hex), waiting for it to be computed.
    ///
    /// # Errors
    /// [`ReqError`]; a timeout is transient.
    pub async fn sha256(
        &self,
        vpath: &str,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<String, ReqError> {
        let mut url = self.url.api("hash");
        url.query_pairs_mut().append_pair("path", vpath);
        let deadline = tokio::time::Instant::now() + timeout;
        let mut pause = Duration::from_millis(250);
        loop {
            let res = self.get(url.clone(), &[]).await?;
            match res.status() {
                StatusCode::OK => {
                    let body: HashBody = res
                        .json()
                        .await
                        .map_err(|e| ReqError::Transient(transport(e)))?;
                    return body
                        .sha256
                        .map(|h| h.to_ascii_lowercase())
                        .ok_or_else(|| ReqError::Transient("the sender returned no hash".into()));
                }
                StatusCode::ACCEPTED => {}
                other => {
                    return Err(ReqError::Transient(format!(
                        "the hash request failed with {other}"
                    )))
                }
            }
            if tokio::time::Instant::now() + pause > deadline {
                return Err(ReqError::Transient(
                    "timed out waiting for the sender to compute the SHA-256".into(),
                ));
            }
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                () = cancel.cancelled() => return Err(ReqError::Fatal(GetError::Interrupted)),
            }
            pause = (pause * 2).min(Duration::from_secs(2));
        }
    }

    /// URL of `GET /file?path=…`.
    #[must_use]
    pub fn file_url(&self, vpath: &str) -> Url {
        let mut url = self.url.api("file");
        url.query_pairs_mut().append_pair("path", vpath);
        url
    }
}

/// Parses one manifest line. Blank lines are `Ok(None)`.
///
/// The line comes from the sender, so it is untrusted: this only checks that
/// it is a well-formed entry (the path is made safe later by
/// [`crate::sanitize::sanitize_vpath`]).
///
/// # Errors
/// A fatal error for a line that is not a valid entry.
pub fn parse_manifest_line(line: &[u8]) -> Result<Option<ManifestEntry>, ReqError> {
    if line.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    serde_json::from_slice::<ManifestEntry>(line)
        .map(Some)
        .map_err(|e| {
            ReqError::Fatal(GetError::Runtime(format!(
                "the sender sent an unreadable manifest line: {e}"
            )))
        })
}

/// Reads NDJSON lines from a streaming response.
pub struct ManifestReader {
    res: Response,
    buf: Vec<u8>,
    done: bool,
}

impl ManifestReader {
    /// The next entry, or `None` at the end of the manifest.
    ///
    /// # Errors
    /// A transient error when the stream breaks; a line that is not valid
    /// JSON or is absurdly long is fatal for the run.
    pub async fn next(&mut self) -> Result<Option<ManifestEntry>, ReqError> {
        loop {
            if let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=pos).collect();
                let line = &line[..line.len() - 1];
                match parse_manifest_line(line)? {
                    Some(entry) => return Ok(Some(entry)),
                    None => continue,
                }
            }
            if self.buf.len() > MAX_MANIFEST_LINE {
                return Err(ReqError::Fatal(GetError::Runtime(
                    "the sender sent an oversized manifest line".into(),
                )));
            }
            if self.done {
                if self.buf.iter().all(u8::is_ascii_whitespace) {
                    return Ok(None);
                }
                // A final line without a newline.
                self.buf.push(b'\n');
                continue;
            }
            match self.res.chunk().await {
                Ok(Some(chunk)) => self.buf.extend_from_slice(&chunk),
                Ok(None) => self.done = true,
                Err(e) => return Err(ReqError::Transient(transport(e))),
            }
        }
    }
}

pub(crate) fn retry_after(res: &Response) -> Option<Duration> {
    res.headers()
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

async fn error_code(res: Response) -> String {
    #[derive(Deserialize)]
    struct Envelope {
        error: Inner,
    }
    #[derive(Deserialize)]
    struct Inner {
        code: String,
    }
    res.json::<Envelope>()
        .await
        .map(|e| e.error.code)
        .unwrap_or_default()
}
