//! Parsing of share links: `http(s)://host:port/s/<id>#k=<token>[&fp=<spki>]`.

use crate::error::GetError;
use alchemydrop_core::{redact::Redacted, util};
use reqwest::Url;

/// A parsed share link.
#[derive(Debug, Clone)]
pub struct ShareUrl {
    /// `scheme://host:port` (no path, no secrets).
    pub origin: Url,
    /// The share id (`/s/<id>`).
    pub share_id: String,
    /// The access token from `#k=`.
    pub token: Redacted<String>,
    /// SPKI SHA-256 from `#fp=`, when the link carries a pin.
    pub pin: Option<[u8; 32]>,
}

impl ShareUrl {
    /// Parses `text`.
    ///
    /// # Errors
    /// [`GetError::Usage`] with a message that never echoes the token.
    pub fn parse(text: &str) -> Result<Self, GetError> {
        let usage = |m: &str| GetError::Usage(m.to_string());
        let url = Url::parse(text.trim()).map_err(|e| {
            GetError::Usage(format!("not a valid share link ({e}); quote the whole URL"))
        })?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(usage("the share link must start with http:// or https://"));
        }
        if url.host_str().is_none() {
            return Err(usage("the share link has no host"));
        }
        let mut segments = url.path_segments().ok_or_else(|| usage("bad share link"))?;
        if segments.next() != Some("s") {
            return Err(usage(
                "the share link must look like http://HOST:PORT/s/<id>#k=<token>",
            ));
        }
        let share_id = segments
            .next()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| usage("the share link has no share id (/s/<id>)"))?
            .to_string();

        let fragment = url.fragment().ok_or_else(|| {
            usage("the share link has no #k=<token> part; copy the complete link (quote it in the shell)")
        })?;
        let mut token = None;
        let mut pin = None;
        for pair in fragment.split('&') {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            match key {
                "k" => token = Some(percent_decode(value)),
                "fp" => {
                    let bytes = util::b64url_decode(value)
                        .filter(|b| b.len() == 32)
                        .ok_or_else(|| usage("the fingerprint (#fp=) in the link is malformed"))?;
                    let mut fixed = [0u8; 32];
                    fixed.copy_from_slice(&bytes);
                    pin = Some(fixed);
                }
                _ => {}
            }
        }
        let token = token
            .filter(|t| !t.is_empty())
            .ok_or_else(|| usage("the share link has no #k=<token> part"))?;

        let mut origin = url;
        origin.set_path("");
        origin.set_query(None);
        origin.set_fragment(None);
        Ok(Self {
            origin,
            share_id,
            token: Redacted::new(token),
            pin,
        })
    }

    /// `https`?
    #[must_use]
    pub fn is_https(&self) -> bool {
        self.origin.scheme() == "https"
    }

    /// The link without any secret (token and pin), for state files and logs.
    #[must_use]
    pub fn without_secrets(&self) -> String {
        format!(
            "{}/s/{}",
            self.origin.as_str().trim_end_matches('/'),
            self.share_id
        )
    }

    /// `<origin>/api/s/<id>/<tail>`.
    pub(crate) fn api(&self, tail: &str) -> Url {
        let mut url = self.origin.clone();
        url.set_path(&format!("/api/s/{}/{tail}", self.share_id));
        url
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| char::from(b).to_digit(16);
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(u8::try_from(h * 16 + l).unwrap_or(b'%'));
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIN: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

    #[test]
    fn parses_http_and_https_links() {
        let u = ShareUrl::parse("http://192.168.1.20:47800/s/k3F9xQ2a#k=Vt8abc").unwrap();
        assert_eq!(u.share_id, "k3F9xQ2a");
        assert_eq!(u.token.expose(), "Vt8abc");
        assert!(u.pin.is_none());
        assert!(!u.is_https());
        assert_eq!(u.without_secrets(), "http://192.168.1.20:47800/s/k3F9xQ2a");
        assert_eq!(
            u.api("manifest").as_str(),
            "http://192.168.1.20:47800/api/s/k3F9xQ2a/manifest"
        );

        let u = ShareUrl::parse(&format!("https://[fd00::5]:47800/s/abc#k=tok&fp={PIN}")).unwrap();
        assert!(u.is_https());
        assert_eq!(u.pin.unwrap()[..4], [0, 1, 2, 3]);
        assert_eq!(u.token.expose(), "tok");
        // Order of fragment parameters does not matter.
        let u = ShareUrl::parse(&format!("https://h:1/s/abc#fp={PIN}&k=tok")).unwrap();
        assert_eq!(u.token.expose(), "tok");
        assert!(u.pin.is_some());
    }

    #[test]
    fn rejects_bad_links_without_echoing_the_token() {
        for bad in [
            "ftp://h/s/a#k=t",
            "http://h:1/x/a#k=t",
            "http://h:1/s/#k=t",
            "http://h:1/s/abc",
            "http://h:1/s/abc#k=",
            "http://h:1/s/abc#fp=zz&k=t",
            "not a url",
        ] {
            let err = ShareUrl::parse(bad).unwrap_err();
            assert!(matches!(err, GetError::Usage(_)), "{bad}");
            let text = err.to_string();
            assert!(!text.contains("k=t"), "{text}");
        }
    }

    #[test]
    fn debug_hides_the_token() {
        let u = ShareUrl::parse("http://h:1/s/abc#k=supersecret").unwrap();
        assert!(!format!("{u:?}").contains("supersecret"));
    }

    #[test]
    fn percent_escapes_in_the_token_are_decoded() {
        let u = ShareUrl::parse("http://h:1/s/abc#k=a%2Bb%zz").unwrap();
        assert_eq!(u.token.expose(), "a+b%zz");
    }
}
