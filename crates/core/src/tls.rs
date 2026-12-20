//! Device identity for `--tls` (feature `tls`).
//!
//! The first `--tls` run creates an ECDSA P-256 key and a self-signed
//! certificate in `<config dir>/alchemydrop/identity/` (`key.pem`, `cert.pem`,
//! `meta.json`; the directory is `0700`, the files `0600`). The identity is
//! reused across runs so browsers remember their exception, and so that
//! `alchemydrop get` can pin the **SPKI hash** (the hash of the public key),
//! which stays the same when the certificate is re-issued for a new LAN IP or
//! because it is about to expire. Only [`Store::rotate`] changes the key.
//!
//! Two fingerprints exist (plan §10.4.2): the certificate SHA-256, which
//! humans compare in a browser's certificate viewer, and the SPKI SHA-256,
//! which is carried in the share URL (`&fp=`) and pinned by the client.
//!
//! The private key never leaves the identity directory: [`Identity`] keeps it
//! in a private field and its `Debug` output only shows public facts.

use crate::{redact::Redacted, util};
use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose, PublicKeyData, SanType, SerialNumber, PKCS_ECDSA_P256_SHA256,
};
use rustls::{
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    ServerConfig,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fmt::Write as _,
    fs,
    io::{self, Write as _},
    net::IpAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};
use time::OffsetDateTime;

/// Certificate validity.
const VALIDITY: Duration = Duration::from_hours(365 * 24);
/// `not_before` is backdated this much to tolerate receivers with a slow clock.
const BACKDATE: Duration = Duration::from_hours(24);
/// A certificate expiring within this window is re-issued at startup.
pub const RENEW_WINDOW: Duration = Duration::from_hours(30 * 24);

pub use crate::config::CONFIG_DIR_ENV;

/// Everything that can go wrong with the device identity.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    /// File-system failure.
    #[error("{context}: {source}")]
    Io {
        /// What was being done.
        context: String,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
    /// The OS has no per-user configuration directory.
    #[error("could not determine the configuration directory")]
    NoConfigDir,
    /// Key or certificate generation failed.
    #[error("could not generate the device certificate: {0}")]
    Generate(String),
    /// A stored file could not be understood. The key is never overwritten
    /// silently; run `alchemydrop cert rotate` to start over.
    #[error(
        "{what} is unreadable ({reason}); run `alchemydrop cert rotate` to create a new identity"
    )]
    Corrupt {
        /// Which file.
        what: &'static str,
        /// Why it was rejected (never contains key material).
        reason: String,
    },
    /// rustls rejected the identity.
    #[error("TLS configuration error: {0}")]
    Rustls(#[from] rustls::Error),
}

/// Largest file `read_small` accepts: identity files are a few KiB.
const SMALL_FILE_LIMIT: u64 = 64 * 1024;

/// Reads a small config file (PEM or JSON) completely, refusing anything large.
fn read_small(path: &Path) -> io::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    if len > SMALL_FILE_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is unexpectedly large ({len} bytes)", path.display()),
        ));
    }
    let mut buf = vec![0u8; usize::try_from(len).unwrap_or(0)];
    file.read_exact(&mut buf)?;
    Ok(buf)
}

fn io_err(context: impl Into<String>) -> impl FnOnce(io::Error) -> TlsError {
    let context = context.into();
    move |source| TlsError::Io { context, source }
}

/// Public facts about the certificate (safe to print and log).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IdentityInfo {
    /// SHA-256 of the certificate DER.
    pub cert_sha256: [u8; 32],
    /// SHA-256 of the DER `SubjectPublicKeyInfo` (the pin).
    pub spki_sha256: [u8; 32],
    /// Subject alternative names, IPs first.
    pub sans: Vec<String>,
    /// Start of validity, seconds since the Unix epoch.
    pub not_before: i64,
    /// End of validity, seconds since the Unix epoch.
    pub not_after: i64,
    /// Directory holding the identity files.
    pub dir: PathBuf,
}

impl IdentityInfo {
    /// Certificate fingerprint as colon-separated upper-case hex.
    #[must_use]
    pub fn cert_sha256_colon(&self) -> String {
        colon_hex(&self.cert_sha256)
    }

    /// Short certificate fingerprint `XXXX-XXXX-XXXX-XXXX` (first 8 bytes).
    #[must_use]
    pub fn cert_short(&self) -> String {
        short_fingerprint(&self.cert_sha256)
    }

    /// The pin carried in share URLs: base64url (no padding) of the SPKI hash.
    #[must_use]
    pub fn spki_b64url(&self) -> String {
        util::b64url_encode(&self.spki_sha256)
    }
}

/// Upper-case hex with `:` between bytes.
#[must_use]
pub fn colon_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            out.push(':');
        }
        let _ = write!(out, "{b:02X}");
    }
    out
}

/// `XXXX-XXXX-XXXX-XXXX`: the first 8 bytes of a fingerprint.
#[must_use]
pub fn short_fingerprint(sha256: &[u8; 32]) -> String {
    let mut out = String::with_capacity(19);
    for (i, b) in sha256.iter().take(8).enumerate() {
        if i > 0 && i % 2 == 0 {
            out.push('-');
        }
        let _ = write!(out, "{b:02X}");
    }
    out
}

/// SHA-256 of the DER `SubjectPublicKeyInfo` of the end-entity certificate.
///
/// # Errors
/// [`TlsError::Corrupt`] when `cert_der` is not an X.509 certificate.
pub fn spki_sha256_of_cert(cert_der: &[u8]) -> Result<[u8; 32], TlsError> {
    let (_, cert) =
        x509_parser::parse_x509_certificate(cert_der).map_err(|e| TlsError::Corrupt {
            what: "the certificate",
            reason: e.to_string(),
        })?;
    Ok(Sha256::digest(cert.tbs_certificate.subject_pki.raw).into())
}

/// SHA-256 of a certificate's DER encoding.
#[must_use]
pub fn cert_sha256(cert_der: &[u8]) -> [u8; 32] {
    Sha256::digest(cert_der).into()
}

/// What the certificate must cover.
#[derive(Debug, Clone)]
pub struct IdentityRequest<'a> {
    /// The interface address receivers will connect to; the certificate is
    /// re-issued if it does not list it.
    pub required_ip: IpAddr,
    /// Every private LAN address of this machine (listed as SANs too).
    pub lan_ips: &'a [IpAddr],
    /// The computer's host name (`<hostname>.local` becomes a SAN).
    pub hostname: &'a str,
}

/// A loaded device identity: certificate plus private key.
pub struct Identity {
    cert_der: CertificateDer<'static>,
    key_der: Redacted<Vec<u8>>,
    info: IdentityInfo,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("info", &self.info)
            .field("key", &"***")
            .finish_non_exhaustive()
    }
}

impl Identity {
    /// Public facts about this identity.
    #[must_use]
    pub fn info(&self) -> &IdentityInfo {
        &self.info
    }

    /// The certificate in DER form.
    #[must_use]
    pub fn cert_der(&self) -> &CertificateDer<'static> {
        &self.cert_der
    }
}

/// Builds the server-side TLS configuration: TLS 1.3 only, ALPN `http/1.1`,
/// stateless session tickets, `aws-lc-rs` provider.
///
/// # Errors
/// [`TlsError::Rustls`] when rustls rejects the certificate/key pair.
pub fn rustls_server_config(identity: &Identity) -> Result<Arc<ServerConfig>, TlsError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(identity.key_der.expose().clone()));
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(vec![identity.cert_der.clone()], key)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    config.ticketer = rustls::crypto::aws_lc_rs::Ticketer::new()?;
    Ok(Arc::new(config))
}

#[derive(Debug, Serialize, Deserialize)]
struct Meta {
    created: String,
    #[serde(default)]
    reissued: Option<String>,
    spki_sha256: String,
    cert_sha256: String,
}

/// The identity directory.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// The per-user location: `<config dir>/alchemydrop/identity`, or
    /// `$ALCHEMYDROP_CONFIG_DIR/identity` when that variable is set.
    ///
    /// # Errors
    /// [`TlsError::NoConfigDir`] when the OS reports no config directory.
    pub fn default_location() -> Result<Self, TlsError> {
        let base = crate::config::config_dir().map_err(|_| TlsError::NoConfigDir)?;
        Ok(Self::at(base.join("identity")))
    }

    /// A store in an explicit directory (tests).
    #[must_use]
    pub fn at(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The directory.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn key_path(&self) -> PathBuf {
        self.dir.join("key.pem")
    }
    fn cert_path(&self) -> PathBuf {
        self.dir.join("cert.pem")
    }
    fn meta_path(&self) -> PathBuf {
        self.dir.join("meta.json")
    }

    /// Public facts about the stored certificate, if there is one. Does not
    /// read the private key.
    ///
    /// # Errors
    /// I/O errors, or [`TlsError::Corrupt`] for an unparsable certificate.
    pub fn show(&self) -> Result<Option<IdentityInfo>, TlsError> {
        let path = self.cert_path();
        match read_small(&path) {
            Ok(pem) => {
                let der = CertificateDer::from_pem_slice(&pem).map_err(|e| TlsError::Corrupt {
                    what: "cert.pem",
                    reason: e.to_string(),
                })?;
                Ok(Some(describe(&der, &self.dir)?))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_err(format!("reading {}", path.display()))(e)),
        }
    }

    /// Opens the identity, creating it on first use and re-issuing the
    /// certificate (same key, so the SPKI pin stays stable) when it does not
    /// cover `req.required_ip` or expires within [`RENEW_WINDOW`].
    ///
    /// # Errors
    /// See [`TlsError`]. An unreadable key is an error, never silently replaced.
    pub fn load_or_create(
        &self,
        req: &IdentityRequest<'_>,
        now: SystemTime,
    ) -> Result<Identity, TlsError> {
        self.prepare_dir()?;
        let key_path = self.key_path();
        let (key_pair, fresh_key) = if key_path.exists() {
            fix_permissions(&key_path, 0o600)?;
            let pem = Redacted::new(
                read_small(&key_path)
                    .map_err(io_err(format!("reading {}", key_path.display())))
                    .and_then(|b| {
                        String::from_utf8(b).map_err(|_| TlsError::Corrupt {
                            what: "key.pem",
                            reason: "not valid UTF-8".into(),
                        })
                    })?,
            );
            let key = KeyPair::from_pem(pem.expose()).map_err(|e| TlsError::Corrupt {
                what: "key.pem",
                reason: e.to_string(),
            })?;
            (key, false)
        } else {
            let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
                .map_err(|e| TlsError::Generate(e.to_string()))?;
            let pem = Redacted::new(key.serialize_pem());
            write_private(&key_path, pem.expose().as_bytes())?;
            (key, true)
        };
        self.ensure_certificate(&key_pair, req, now, fresh_key)
    }

    /// Replaces the key and certificate. Existing pins and browser exceptions
    /// stop working.
    ///
    /// # Errors
    /// See [`TlsError`].
    pub fn rotate(&self, req: &IdentityRequest<'_>, now: SystemTime) -> Result<Identity, TlsError> {
        self.prepare_dir()?;
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|e| TlsError::Generate(e.to_string()))?;
        let pem = Redacted::new(key.serialize_pem());
        write_private(&self.key_path(), pem.expose().as_bytes())?;
        // A stale certificate for the old key must not survive a failure below.
        let _ = fs::remove_file(self.cert_path());
        let _ = fs::remove_file(self.meta_path());
        self.ensure_certificate(&key, req, now, true)
    }

    fn prepare_dir(&self) -> Result<(), TlsError> {
        if !self.dir.exists() {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                // Created private from the start, so the first run does not warn
                // about (or briefly allow) a world-readable directory.
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(&self.dir)
                .map_err(io_err(format!("creating {}", self.dir.display())))?;
        }
        fix_permissions(&self.dir, 0o700)
    }

    fn ensure_certificate(
        &self,
        key: &KeyPair,
        req: &IdentityRequest<'_>,
        now: SystemTime,
        fresh_key: bool,
    ) -> Result<Identity, TlsError> {
        let cert_path = self.cert_path();
        let existing = match read_small(&cert_path) {
            Ok(pem) => CertificateDer::from_pem_slice(&pem).ok(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(io_err(format!("reading {}", cert_path.display()))(e)),
        };
        if existing.is_some() {
            fix_permissions(&cert_path, 0o600)?;
        }
        let key_spki: [u8; 32] = Sha256::digest(key.subject_public_key_info()).into();
        let usable = existing.filter(|der| certificate_is_usable(der, &key_spki, req, now));

        let (cert_der, reissued) = if let Some(der) = usable {
            (der, false)
        } else {
            let der = issue(key, req, now)?;
            let pem = pem_encode("CERTIFICATE", der.as_ref());
            write_private(&cert_path, pem.as_bytes())?;
            (der, true)
        };

        let info = describe(&cert_der, &self.dir)?;
        self.update_meta(&info, reissued, fresh_key, now)?;
        let key_der = Redacted::new(key.serialize_der());
        Ok(Identity {
            cert_der,
            key_der,
            info,
        })
    }

    fn update_meta(
        &self,
        info: &IdentityInfo,
        reissued: bool,
        fresh_key: bool,
        now: SystemTime,
    ) -> Result<(), TlsError> {
        let previous: Option<Meta> = read_small(&self.meta_path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        let stamp = |t: SystemTime| {
            OffsetDateTime::from(t)
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default()
        };
        let created = match (&previous, fresh_key) {
            (Some(m), false) => m.created.clone(),
            (_, true) => stamp(now),
            (None, false) => stamp(unix_to_system(info.not_before)),
        };
        let reissued_at = if reissued && !fresh_key {
            Some(stamp(now))
        } else {
            previous.and_then(|m| m.reissued).filter(|_| !fresh_key)
        };
        let meta = Meta {
            created,
            reissued: reissued_at,
            spki_sha256: info.spki_b64url(),
            cert_sha256: info.cert_sha256_colon(),
        };
        let json =
            serde_json::to_vec_pretty(&meta).map_err(|e| TlsError::Generate(e.to_string()))?;
        write_private(&self.meta_path(), &json)
    }
}

fn unix_to_system(secs: i64) -> SystemTime {
    let magnitude = Duration::from_secs(secs.unsigned_abs());
    if secs >= 0 {
        SystemTime::UNIX_EPOCH + magnitude
    } else {
        SystemTime::UNIX_EPOCH - magnitude
    }
}

fn unix_secs_signed(t: SystemTime) -> i64 {
    match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_secs()).unwrap_or(i64::MAX),
    }
}

/// True when `der` belongs to the key, lists the required IP and is not about
/// to expire.
fn certificate_is_usable(
    der: &CertificateDer<'_>,
    key_spki: &[u8; 32],
    req: &IdentityRequest<'_>,
    now: SystemTime,
) -> bool {
    let Ok((_, cert)) = x509_parser::parse_x509_certificate(der) else {
        return false;
    };
    let spki: [u8; 32] = Sha256::digest(cert.tbs_certificate.subject_pki.raw).into();
    if &spki != key_spki {
        return false;
    }
    let renew_at = unix_secs_signed(now) + i64::try_from(RENEW_WINDOW.as_secs()).unwrap_or(0);
    if cert.validity().not_after.timestamp() <= renew_at {
        return false;
    }
    san_ips(&cert).contains(&req.required_ip)
}

fn san_ips(cert: &x509_parser::certificate::X509Certificate<'_>) -> Vec<IpAddr> {
    use x509_parser::extensions::GeneralName;
    let Ok(Some(ext)) = cert.subject_alternative_name() else {
        return Vec::new();
    };
    ext.value
        .general_names
        .iter()
        .filter_map(|n| match n {
            GeneralName::IPAddress(raw) => match raw.len() {
                4 => <[u8; 4]>::try_from(*raw).ok().map(IpAddr::from),
                16 => <[u8; 16]>::try_from(*raw).ok().map(IpAddr::from),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn describe(der: &CertificateDer<'_>, dir: &Path) -> Result<IdentityInfo, TlsError> {
    use x509_parser::extensions::GeneralName;
    let (_, cert) = x509_parser::parse_x509_certificate(der).map_err(|e| TlsError::Corrupt {
        what: "the certificate",
        reason: e.to_string(),
    })?;
    let mut sans: Vec<String> = san_ips(&cert).iter().map(ToString::to_string).collect();
    if let Ok(Some(ext)) = cert.subject_alternative_name() {
        sans.extend(ext.value.general_names.iter().filter_map(|n| match n {
            GeneralName::DNSName(name) => Some((*name).to_string()),
            _ => None,
        }));
    }
    Ok(IdentityInfo {
        cert_sha256: cert_sha256(der),
        spki_sha256: Sha256::digest(cert.tbs_certificate.subject_pki.raw).into(),
        sans,
        not_before: cert.validity().not_before.timestamp(),
        not_after: cert.validity().not_after.timestamp(),
        dir: dir.to_path_buf(),
    })
}

/// `<hostname>.local` in the form mDNS uses (letters, digits and hyphens).
fn mdns_name(hostname: &str) -> Option<String> {
    let first_label = hostname.split('.').next().unwrap_or(hostname);
    let cleaned: String = first_label
        .chars()
        .filter(|c| *c != '\'' && *c != '\u{2019}')
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('-').to_string();
    (!cleaned.is_empty()).then(|| format!("{cleaned}.local"))
}

fn issue(
    key: &KeyPair,
    req: &IdentityRequest<'_>,
    now: SystemTime,
) -> Result<CertificateDer<'static>, TlsError> {
    let gen_err = |e: rcgen::Error| TlsError::Generate(e.to_string());

    let mut ips: Vec<IpAddr> = req.lan_ips.to_vec();
    ips.push(req.required_ip);
    ips.push(IpAddr::from([127, 0, 0, 1]));
    ips.sort();
    ips.dedup();
    let mut sans: Vec<SanType> = ips.into_iter().map(SanType::IpAddress).collect();
    let mut names = vec!["localhost".to_string()];
    names.extend(mdns_name(req.hostname));
    for name in names {
        sans.push(SanType::DnsName(name.as_str().try_into().map_err(gen_err)?));
    }

    let mut params = CertificateParams::default();
    params.subject_alt_names = sans;
    let mut dn = DistinguishedName::new();
    let shown_host: String = req
        .hostname
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect();
    dn.push(DnType::CommonName, format!("AlchemyDrop {shown_host}"));
    params.distinguished_name = dn;
    params.is_ca = IsCa::NoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.not_before = OffsetDateTime::from(now - BACKDATE);
    params.not_after = OffsetDateTime::from(now + VALIDITY);
    params.serial_number = Some(random_serial());
    let cert = params.self_signed(key).map_err(gen_err)?;
    Ok(cert.der().clone())
}

/// A random 128-bit serial number that is positive and non-zero as DER requires.
fn random_serial() -> SerialNumber {
    let mut bytes = util::random_bytes::<16>();
    bytes[0] = (bytes[0] & 0x7f) | 0x40;
    SerialNumber::from_slice(&bytes)
}

fn pem_encode(label: &str, der: &[u8]) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let b64 = STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push('\n');
    }
    let _ = writeln!(out, "-----END {label}-----");
    out
}

/// Writes `bytes` to `path` atomically with mode `0600`.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), TlsError> {
    let tmp = path.with_extension("tmp");
    let context = format!("writing {}", path.display());
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(io_err(context))?;
    // A leftover file with looser permissions (older run, copied by hand) is tightened.
    fix_permissions(path, 0o600)
}

/// Makes `path` private (`mode`), warning when it was readable by others.
#[cfg(unix)]
fn fix_permissions(path: &Path, mode: u32) -> Result<(), TlsError> {
    use std::os::unix::fs::PermissionsExt;
    let current = fs::metadata(path)
        .map_err(io_err(format!(
            "reading the permissions of {}",
            path.display()
        )))?
        .permissions()
        .mode()
        & 0o7777;
    if current != mode {
        if current & 0o077 != 0 {
            tracing::warn!(
                path = %path.display(),
                found = format!("{current:o}"),
                "identity file was accessible to other users; tightening permissions"
            );
        }
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(io_err(format!(
            "setting the permissions of {}",
            path.display()
        )))?;
    }
    Ok(())
}

/// Windows has no mode bits. A folder under the user profile (the default,
/// `%APPDATA%\alchemydrop`) is only readable by its owner, administrators and
/// the system, so nothing is changed; if the ACL grants access to everybody
/// (an identity folder moved to a shared place), that is logged. Changing an
/// ACL needs `icacls` and could lock the user out, so it is left to the user.
#[cfg(windows)]
#[allow(clippy::unnecessary_wraps)] // same signature as the Unix version, which can fail
fn fix_permissions(path: &Path, _mode: u32) -> Result<(), TlsError> {
    let broad = crate::platform::broad_acl_principals_of(path);
    if !broad.is_empty() {
        tracing::warn!(
            path = %path.display(),
            principals = %broad.join(", "),
            "the identity location is readable by other users of this computer; keep it under your profile"
        );
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // test code reads tiny fixtures
mod tests {
    use super::*;

    fn req<'a>(ip: &str, lan: &'a [IpAddr]) -> IdentityRequest<'a> {
        IdentityRequest {
            required_ip: ip.parse().unwrap(),
            lan_ips: lan,
            hostname: "Test Host",
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let tmp = tempfile::tempdir().unwrap();
        let s = Store::at(tmp.path().join("identity"));
        (tmp, s)
    }

    #[test]
    fn generated_once_and_reused() {
        let (_tmp, s) = store();
        let now = SystemTime::now();
        let lan: Vec<IpAddr> = vec!["192.168.1.20".parse().unwrap()];
        let a = s.load_or_create(&req("192.168.1.20", &lan), now).unwrap();
        let key_before = fs::read(s.key_path()).unwrap();
        let meta_before = fs::read_to_string(s.meta_path()).unwrap();
        let b = s.load_or_create(&req("192.168.1.20", &lan), now).unwrap();
        assert_eq!(a.info().cert_sha256, b.info().cert_sha256, "same cert");
        assert_eq!(a.info().spki_sha256, b.info().spki_sha256);
        assert_eq!(key_before, fs::read(s.key_path()).unwrap(), "key untouched");
        assert_eq!(meta_before, fs::read_to_string(s.meta_path()).unwrap());
    }

    #[test]
    fn sans_cover_lan_hostname_localhost_and_loopback() {
        let (_tmp, s) = store();
        let lan: Vec<IpAddr> = vec!["10.0.0.6".parse().unwrap(), "172.16.4.2".parse().unwrap()];
        let id = s
            .load_or_create(&req("192.168.1.20", &lan), SystemTime::now())
            .unwrap();
        let sans = &id.info().sans;
        for want in [
            "192.168.1.20",
            "10.0.0.6",
            "172.16.4.2",
            "127.0.0.1",
            "localhost",
            "test-host.local",
        ] {
            assert!(sans.iter().any(|s| s == want), "missing {want} in {sans:?}");
        }
    }

    #[test]
    fn reissue_on_ip_change_keeps_the_spki() {
        let (_tmp, s) = store();
        let now = SystemTime::now();
        let a = s.load_or_create(&req("192.168.1.20", &[]), now).unwrap();
        let key_before = fs::read(s.key_path()).unwrap();
        let b = s.load_or_create(&req("192.168.7.9", &[]), now).unwrap();
        assert_eq!(a.info().spki_sha256, b.info().spki_sha256, "pin is stable");
        assert_ne!(
            a.info().cert_sha256,
            b.info().cert_sha256,
            "new certificate"
        );
        assert!(b.info().sans.iter().any(|s| s == "192.168.7.9"));
        assert_eq!(key_before, fs::read(s.key_path()).unwrap());
        let meta: Meta = serde_json::from_slice(&fs::read(s.meta_path()).unwrap()).unwrap();
        assert!(meta.reissued.is_some(), "reissue time recorded");
        assert_eq!(meta.spki_sha256, b.info().spki_b64url());
        assert_eq!(meta.cert_sha256, b.info().cert_sha256_colon());
    }

    #[test]
    fn reissue_when_expiring_within_30_days() {
        let (_tmp, s) = store();
        let now = SystemTime::now();
        let first = s.load_or_create(&req("192.168.1.20", &[]), now).unwrap();
        // 20 days left → renewed (same key); 25 days left again → renewed; fresh → kept.
        let later = now + Duration::from_hours(345 * 24);
        let second = s.load_or_create(&req("192.168.1.20", &[]), later).unwrap();
        assert_eq!(first.info().spki_sha256, second.info().spki_sha256);
        assert_ne!(first.info().cert_sha256, second.info().cert_sha256);
        assert!(second.info().not_after > first.info().not_after);
        let soon = later + Duration::from_hours(340 * 24);
        let third = s.load_or_create(&req("192.168.1.20", &[]), soon).unwrap();
        assert_ne!(
            second.info().cert_sha256,
            third.info().cert_sha256,
            "expiring is renewed"
        );
        let fourth = s
            .load_or_create(&req("192.168.1.20", &[]), soon + Duration::from_hours(1))
            .unwrap();
        assert_eq!(
            third.info().cert_sha256,
            fourth.info().cert_sha256,
            "fresh is kept"
        );
    }

    #[test]
    fn rotate_changes_the_spki() {
        let (_tmp, s) = store();
        let now = SystemTime::now();
        let a = s.load_or_create(&req("192.168.1.20", &[]), now).unwrap();
        let b = s.rotate(&req("192.168.1.20", &[]), now).unwrap();
        assert_ne!(a.info().spki_sha256, b.info().spki_sha256);
        let c = s.load_or_create(&req("192.168.1.20", &[]), now).unwrap();
        assert_eq!(
            b.info().cert_sha256,
            c.info().cert_sha256,
            "rotated identity persists"
        );
        let meta: Meta = serde_json::from_slice(&fs::read(s.meta_path()).unwrap()).unwrap();
        assert!(meta.reissued.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn permissions_are_enforced_and_repaired() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, s) = store();
        let now = SystemTime::now();
        s.load_or_create(&req("192.168.1.20", &[]), now).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(s.dir()), 0o700);
        for f in [s.key_path(), s.cert_path(), s.meta_path()] {
            assert_eq!(mode(&f), 0o600, "{}", f.display());
        }
        // Someone loosened them: opening tightens them again.
        fs::set_permissions(s.key_path(), fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(s.dir(), fs::Permissions::from_mode(0o755)).unwrap();
        s.load_or_create(&req("192.168.1.20", &[]), now).unwrap();
        assert_eq!(mode(&s.key_path()), 0o600);
        assert_eq!(mode(s.dir()), 0o700);
    }

    #[test]
    fn corrupt_key_is_an_error_and_is_not_overwritten() {
        let (_tmp, s) = store();
        let now = SystemTime::now();
        s.load_or_create(&req("192.168.1.20", &[]), now).unwrap();
        fs::write(s.key_path(), "not a key").unwrap();
        let err = s
            .load_or_create(&req("192.168.1.20", &[]), now)
            .unwrap_err();
        assert!(
            matches!(
                err,
                TlsError::Corrupt {
                    what: "key.pem",
                    ..
                }
            ),
            "{err}"
        );
        assert_eq!(fs::read_to_string(s.key_path()).unwrap(), "not a key");
    }

    #[test]
    fn serials_are_random_positive_and_distinct() {
        let (_tmp, s) = store();
        let now = SystemTime::now();
        let a = s.load_or_create(&req("192.168.1.20", &[]), now).unwrap();
        let b = s.load_or_create(&req("192.168.1.21", &[]), now).unwrap();
        let serial = |id: &Identity| {
            let (_, c) = x509_parser::parse_x509_certificate(id.cert_der()).unwrap();
            c.tbs_certificate.raw_serial().to_vec()
        };
        let (sa, sb) = (serial(&a), serial(&b));
        assert_eq!(sa.len(), 16, "128-bit serial");
        assert!(sa[0] & 0x80 == 0 && sb[0] & 0x80 == 0, "positive");
        assert_ne!(sa, sb);
    }

    #[test]
    fn spki_helper_matches_the_key_and_the_formats_are_stable() {
        let (_tmp, s) = store();
        let id = s
            .load_or_create(&req("192.168.1.20", &[]), SystemTime::now())
            .unwrap();
        let key = KeyPair::from_pem(&fs::read_to_string(s.key_path()).unwrap()).unwrap();
        let want: [u8; 32] = Sha256::digest(key.subject_public_key_info()).into();
        assert_eq!(id.info().spki_sha256, want);
        assert_eq!(spki_sha256_of_cert(id.cert_der()).unwrap(), want);
        assert_eq!(id.info().spki_b64url().len(), 43);

        let info = id.info();
        assert_eq!(info.cert_sha256_colon().split(':').count(), 32);
        let short = info.cert_short();
        assert_eq!(short.len(), 19);
        assert!(short
            .split('-')
            .all(|g| g.len() == 4 && g.chars().all(|c| c.is_ascii_hexdigit())));
        assert!(info.cert_sha256_colon().starts_with(&short[..2]));
        assert_eq!(
            short_fingerprint(&[0xAB; 32]),
            "ABAB-ABAB-ABAB-ABAB",
            "grouped in pairs of bytes"
        );
    }

    #[test]
    fn show_reads_the_certificate_without_the_key() {
        let (_tmp, s) = store();
        assert!(s.show().unwrap().is_none());
        let id = s
            .load_or_create(&req("192.168.1.20", &[]), SystemTime::now())
            .unwrap();
        fs::remove_file(s.key_path()).unwrap();
        assert_eq!(
            s.show().unwrap().unwrap().cert_sha256,
            id.info().cert_sha256
        );
    }

    #[test]
    fn debug_output_never_contains_key_material() {
        let (_tmp, s) = store();
        let id = s
            .load_or_create(&req("192.168.1.20", &[]), SystemTime::now())
            .unwrap();
        let text = format!("{id:?}");
        assert!(text.contains("***"));
        let der_b64 = util::b64url_encode(id.key_der.expose());
        assert!(!text.contains(&der_b64[..16]));
        assert!(!text.contains("PRIVATE"));
    }

    #[test]
    fn server_config_is_tls13_only_with_http1_alpn() {
        let (_tmp, s) = store();
        let id = s
            .load_or_create(&req("192.168.1.20", &[]), SystemTime::now())
            .unwrap();
        let config = rustls_server_config(&id).unwrap();
        assert_eq!(config.alpn_protocols, vec![b"http/1.1".to_vec()]);
        assert!(config.ticketer.enabled(), "session tickets are on");
    }

    #[test]
    fn mdns_names_are_sanitised() {
        assert_eq!(
            mdns_name("Office-Laptop-01").as_deref(),
            Some("office-laptop-01.local")
        );
        assert_eq!(
            mdns_name("Girish's MacBook Pro").as_deref(),
            Some("girishs-macbook-pro.local")
        );
        assert_eq!(mdns_name("host.example.com").as_deref(), Some("host.local"));
        assert_eq!(mdns_name("..."), None);
    }
}
