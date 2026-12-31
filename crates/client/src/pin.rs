//! TLS pinning: trust the server iff the SHA-256 of its public key (SPKI)
//! equals the pin from the share link.
//!
//! The pin *replaces* chain, name and date validation (a self-signed device
//! certificate has no chain, and its names depend on the IP the sender had).
//! It does **not** replace the handshake signature check: the server must
//! still prove it holds the private key, using the provider's algorithms.

use alchemydrop_core::tls;
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, WebPkiSupportedAlgorithms},
    pki_types::{CertificateDer, ServerName, UnixTime},
    CertificateError, ClientConfig, DigitallySignedStruct, Error, OtherError, SignatureScheme,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use subtle::ConstantTimeEq;

/// Raised (inside a rustls error) when the pin does not match.
#[derive(Debug, thiserror::Error)]
#[error("the certificate does not match the pinned fingerprint")]
pub struct PinMismatch;

/// What the verifier trusts.
#[derive(Debug, Clone, Copy)]
pub enum Trust {
    /// Only a certificate whose SPKI hash is this.
    Pinned([u8; 32]),
    /// Any certificate (`--insecure-accept-any-cert`). Signatures are still verified.
    Any,
}

/// The pinning certificate verifier.
#[derive(Debug)]
pub struct PinVerifier {
    trust: Trust,
    algorithms: WebPkiSupportedAlgorithms,
    mismatch: Arc<AtomicBool>,
}

impl PinVerifier {
    /// A verifier plus the flag it raises on a pin mismatch (the HTTP stack
    /// wraps TLS errors, so callers check the flag instead of digging through
    /// error chains).
    #[must_use]
    pub fn new(trust: Trust, provider: &CryptoProvider) -> (Arc<Self>, Arc<AtomicBool>) {
        let mismatch = Arc::new(AtomicBool::new(false));
        (
            Arc::new(Self {
                trust,
                algorithms: provider.signature_verification_algorithms,
                mismatch: Arc::clone(&mismatch),
            }),
            mismatch,
        )
    }
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let Trust::Pinned(pin) = self.trust else {
            return Ok(ServerCertVerified::assertion());
        };
        let spki = tls::spki_sha256_of_cert(end_entity)
            .map_err(|_| Error::InvalidCertificate(CertificateError::BadEncoding))?;
        if bool::from(spki.ct_eq(&pin)) {
            Ok(ServerCertVerified::assertion())
        } else {
            self.mismatch.store(true, Ordering::SeqCst);
            Err(Error::InvalidCertificate(CertificateError::Other(
                OtherError(Arc::new(PinMismatch)),
            )))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// A TLS 1.3-only client configuration that trusts `trust`, plus the
/// pin-mismatch flag.
///
/// # Errors
/// rustls errors while building the configuration.
pub fn client_config(trust: Trust) -> Result<(ClientConfig, Arc<AtomicBool>), Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let (verifier, mismatch) = PinVerifier::new(trust, &provider);
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok((config, mismatch))
}

/// TLS settings for a client that only ever talks plain `http`.
///
/// reqwest builds its TLS backend even for `http` URLs and, by default, loads
/// the operating system's root certificates; a machine without a CA bundle
/// (a bare Debian container, a static musl binary on a minimal server) then
/// fails with "builder error" before a single byte is sent. This config has an
/// empty root store, so nothing is read from the system, and no HTTPS
/// connection can succeed with it (HTTPS links use [`client_config`]).
///
/// # Errors
/// A rustls error if the crypto provider rejects the protocol versions.
pub fn plain_http_config() -> Result<ClientConfig, Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    Ok(ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alchemydrop_core::tls::{IdentityRequest, Store};
    use rustls::{
        crypto::aws_lc_rs,
        pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
    };
    use std::time::SystemTime;

    fn identity(dir: &std::path::Path) -> tls::Identity {
        Store::at(dir.to_path_buf())
            .load_or_create(
                &IdentityRequest {
                    required_ip: "127.0.0.1".parse().unwrap(),
                    lan_ips: &[],
                    hostname: "t",
                },
                SystemTime::now(),
            )
            .unwrap()
    }

    fn name() -> ServerName<'static> {
        ServerName::try_from("127.0.0.1").unwrap()
    }

    #[test]
    fn matching_pin_is_accepted_and_others_set_the_flag() {
        let tmp = tempfile::tempdir().unwrap();
        let id = identity(tmp.path());
        let provider = aws_lc_rs::default_provider();

        let (ok, flag) = PinVerifier::new(Trust::Pinned(id.info().spki_sha256), &provider);
        ok.verify_server_cert(id.cert_der(), &[], &name(), &[], UnixTime::now())
            .unwrap();
        assert!(!flag.load(Ordering::SeqCst));

        let (bad, flag) = PinVerifier::new(Trust::Pinned([7; 32]), &provider);
        let err = bad
            .verify_server_cert(id.cert_der(), &[], &name(), &[], UnixTime::now())
            .unwrap_err();
        assert!(flag.load(Ordering::SeqCst), "mismatch flag raised");
        assert!(matches!(
            err,
            Error::InvalidCertificate(CertificateError::Other(_))
        ));

        // `Any` accepts without looking at the pin.
        let (any, _) = PinVerifier::new(Trust::Any, &provider);
        any.verify_server_cert(id.cert_der(), &[], &name(), &[], UnixTime::now())
            .unwrap();
    }

    #[test]
    fn expired_names_and_chains_do_not_matter_only_the_pin_does() {
        let tmp = tempfile::tempdir().unwrap();
        let id = identity(tmp.path());
        let provider = aws_lc_rs::default_provider();
        let (v, _) = PinVerifier::new(Trust::Pinned(id.info().spki_sha256), &provider);
        // Far in the future (certificate expired) and a name the cert does not list.
        let future = UnixTime::since_unix_epoch(std::time::Duration::from_secs(4_000_000_000));
        v.verify_server_cert(
            id.cert_der(),
            &[],
            &ServerName::try_from("not-in-the-san.example").unwrap(),
            &[],
            future,
        )
        .unwrap();
    }

    /// A server that presents `cert_of`'s certificate but signs the handshake
    /// with `key_of`'s private key (so the signature cannot match the cert).
    async fn handshake(
        cert_of: &std::path::Path,
        key_of: &std::path::Path,
        trust: Trust,
    ) -> Result<(), std::io::Error> {
        use rustls::{
            server::{ClientHello, ResolvesServerCert},
            sign::CertifiedKey,
            ServerConfig,
        };
        #[derive(Debug)]
        struct Fixed(Arc<CertifiedKey>);
        impl ResolvesServerCert for Fixed {
            fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
                Some(Arc::clone(&self.0))
            }
        }
        let cert = identity_at(cert_of);
        let provider = Arc::new(aws_lc_rs::default_provider());
        let key = provider
            .key_provider
            .load_private_key(PrivateKeyDer::from(PrivatePkcs8KeyDer::from(rcgen_der(
                &std::fs::read_to_string(key_of.join("key.pem")).unwrap(),
            ))))
            .unwrap();
        let certified = Arc::new(CertifiedKey::new(vec![cert.cert_der().clone()], key));
        let server_config = Arc::new(
            ServerConfig::builder_with_provider(provider)
                .with_protocol_versions(&[&rustls::version::TLS13])
                .unwrap()
                .with_no_client_auth()
                .with_cert_resolver(Arc::new(Fixed(certified))),
        );
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(async move {
            tokio_rustls::TlsAcceptor::from(server_config)
                .accept(server_io)
                .await
                .map(|_| ())
        });
        let (client_config, _) = client_config(trust).unwrap();
        let client = tokio_rustls::TlsConnector::from(Arc::new(client_config))
            .connect(name(), client_io)
            .await
            .map(|_| ());
        let _ = server.await;
        client
    }

    fn identity_at(dir: &std::path::Path) -> tls::Identity {
        identity(dir)
    }

    #[tokio::test]
    async fn handshake_signatures_are_still_verified() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let id_a = identity(a.path());
        let _ = identity(b.path());
        // Control: certificate and key belong together → the pinned handshake succeeds.
        handshake(a.path(), a.path(), Trust::Pinned(id_a.info().spki_sha256))
            .await
            .expect("honest server");
        // A man in the middle replays the pinned certificate (it is public) but
        // cannot sign with its key: the handshake must fail, with a pin and without.
        for trust in [Trust::Pinned(id_a.info().spki_sha256), Trust::Any] {
            let err = handshake(a.path(), b.path(), trust)
                .await
                .expect_err("signature by another key must fail");
            assert!(
                err.to_string().to_lowercase().contains("signature")
                    || err.to_string().to_lowercase().contains("decrypt")
                    || err.to_string().to_lowercase().contains("certificate"),
                "{err}"
            );
        }
    }

    fn rcgen_der(pem: &str) -> Vec<u8> {
        use rustls::pki_types::pem::PemObject;
        PrivatePkcs8KeyDer::from_pem_slice(pem.as_bytes())
            .unwrap()
            .secret_pkcs8_der()
            .to_vec()
    }
}
