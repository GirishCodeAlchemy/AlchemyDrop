//! Wire types shared with the web UI. TypeScript definitions are generated
//! into `web/src/shared/api/generated/` by `cargo xtask gen-types`.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Response of `GET /healthz`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HealthResponse {
    /// Always `"ok"` when the server is running.
    pub status: String,
    /// Server version (`CARGO_PKG_VERSION`).
    pub version: String,
}

impl HealthResponse {
    /// Builds the response for the running binary.
    #[must_use]
    pub fn current() -> Self {
        Self {
            status: "ok".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}
