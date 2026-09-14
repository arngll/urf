// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! TLS support for internet-facing servers.
//!
//! Provides certificate loading from PEM files and self-signed certificate
//! generation via `rcgen`. The [`TlsState`] wrapper around a
//! [`tokio_rustls::TlsAcceptor`] is cloneable and shared across all servers.

use std::path::Path;
use std::sync::Arc;

use rustls::ServerConfig;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::TlsAcceptor;

/// Errors arising from TLS configuration.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    /// Certificate file not found.
    #[error("TLS certificate file not found: {0}")]
    CertNotFound(String),

    /// Private key file not found.
    #[error("TLS private key file not found: {0}")]
    KeyNotFound(String),

    /// PEM parsing error.
    #[error("PEM parsing error: {0}")]
    Pem(#[from] rustls_pki_types::pem::Error),

    /// No certificates found in PEM file.
    #[error("no certificates found in PEM file")]
    NoCerts,

    /// No private key found in PEM file.
    #[error("no private key found in PEM file")]
    NoKey,

    /// Rustls configuration error.
    #[error("TLS configuration error: {0}")]
    Rustls(#[from] rustls::Error),

    /// Certificate generation error.
    #[error("certificate generation error: {0}")]
    CertGen(#[from] rcgen::Error),

    /// Mismatched configuration: one of cert/key set but not the other.
    #[error("TLSCERT and TLSKEY must both be set (got cert={has_cert}, key={has_key})")]
    Mismatched { has_cert: bool, has_key: bool },
}

/// Shared TLS state wrapping a [`TlsAcceptor`].
///
/// Cloning is cheap — the inner `ServerConfig` is behind an `Arc`.
#[derive(Clone)]
pub struct TlsState {
    acceptor: TlsAcceptor,
}

impl std::fmt::Debug for TlsState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsState").finish_non_exhaustive()
    }
}

impl TlsState {
    /// Returns a reference to the inner [`TlsAcceptor`].
    pub fn acceptor(&self) -> &TlsAcceptor {
        &self.acceptor
    }
}

/// Load a certificate chain and private key from PEM files.
pub fn load_from_pem(cert_path: &str, key_path: &str) -> Result<TlsState, TlsError> {
    if !Path::new(cert_path).exists() {
        return Err(TlsError::CertNotFound(cert_path.to_string()));
    }
    if !Path::new(key_path).exists() {
        return Err(TlsError::KeyNotFound(key_path.to_string()));
    }

    let certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_file_iter(cert_path)?.collect::<Result<Vec<_>, _>>()?;

    if certs.is_empty() {
        return Err(TlsError::NoCerts);
    }

    let key = PrivateKeyDer::from_pem_file(key_path)?;

    build_tls_state(certs, key)
}

/// Generate a self-signed certificate for the given hostname.
pub fn generate_self_signed(hostname: &str) -> Result<TlsState, TlsError> {
    let mut params = rcgen::CertificateParams::new(vec![hostname.to_string()])?;
    params.distinguished_name.push(rcgen::DnType::CommonName, hostname);

    let key_pair = rcgen::KeyPair::generate()?;
    let cert = params.self_signed(&key_pair)?;

    let cert_der = CertificateDer::from(cert.der().to_vec());
    let key_der = PrivateKeyDer::try_from(key_pair.serialize_der()).map_err(|_| TlsError::NoKey)?;

    build_tls_state(vec![cert_der], key_der)
}

/// Build a [`TlsState`] from a certificate chain and private key.
fn build_tls_state(
    certs: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<TlsState, TlsError> {
    let config = ServerConfig::builder().with_no_client_auth().with_single_cert(certs, key)?;

    Ok(TlsState { acceptor: TlsAcceptor::from(Arc::new(config)) })
}

/// Resolve TLS configuration from config fields.
///
/// Returns `Ok(Some(state))` when TLS is configured, `Ok(None)` when
/// unconfigured, or an error on invalid combinations.
pub fn resolve_tls_config(
    cert_path: &Option<String>,
    key_path: &Option<String>,
    auto_cert: bool,
    hostname: &str,
) -> Result<Option<TlsState>, TlsError> {
    match (cert_path, key_path) {
        (Some(cert), Some(key)) => Ok(Some(load_from_pem(cert, key)?)),
        (None, None) if auto_cert => Ok(Some(generate_self_signed(hostname)?)),
        (None, None) => Ok(None),
        _ => {
            Err(TlsError::Mismatched { has_cert: cert_path.is_some(), has_key: key_path.is_some() })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_self_signed_produces_valid_state() {
        let state = generate_self_signed("testnode").unwrap();
        let _clone = state.clone();
    }

    #[test]
    fn load_from_pem_errors_on_missing_cert() {
        let err = load_from_pem("/nonexistent/cert.pem", "/nonexistent/key.pem");
        assert!(matches!(err, Err(TlsError::CertNotFound(_))));
    }

    #[test]
    fn load_from_pem_errors_on_missing_key() {
        let dir = std::env::temp_dir().join("tls_test_cert");
        let _ = std::fs::write(&dir, "dummy");
        let err = load_from_pem(dir.to_str().unwrap(), "/nonexistent/key.pem");
        let _ = std::fs::remove_file(&dir);
        assert!(matches!(err, Err(TlsError::KeyNotFound(_))));
    }

    #[test]
    fn resolve_returns_none_when_unconfigured() {
        let result = resolve_tls_config(&None, &None, false, "test").unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn resolve_errors_on_mismatched_cert_key() {
        let err = resolve_tls_config(&Some("/tmp/cert.pem".into()), &None, false, "test");
        assert!(matches!(err, Err(TlsError::Mismatched { .. })));
    }

    #[test]
    fn resolve_auto_cert_generates_self_signed() {
        let result = resolve_tls_config(&None, &None, true, "testnode").unwrap();
        assert!(result.is_some());
    }

    #[tokio::test]
    async fn tls_handshake_over_duplex() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let state = generate_self_signed("localhost").unwrap();
        let acceptor = state.acceptor().clone();

        let (client_io, server_io) = tokio::io::duplex(4096);

        // Server: accept TLS then echo.
        let server_task = tokio::spawn(async move {
            let mut tls_stream = acceptor.accept(server_io).await.unwrap();
            let mut buf = [0u8; 64];
            let n = tls_stream.read(&mut buf).await.unwrap();
            assert_eq!(&buf[..n], b"hello");
            tls_stream.write_all(b"world").await.unwrap();
        });

        // Client: connect with a permissive verifier (self-signed).
        let connector = testing::trust_anything();
        let domain = rustls_pki_types::ServerName::try_from("localhost").unwrap();
        let mut client_stream = connector.connect(domain, client_io).await.unwrap();

        client_stream.write_all(b"hello").await.unwrap();
        let mut buf = [0u8; 64];
        let n = client_stream.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"world");

        server_task.await.unwrap();
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::sync::Arc;

    use rustls_pki_types::CertificateDer;
    use tokio_rustls::TlsConnector;

    pub(crate) fn trust_anything() -> TlsConnector {
        let config = rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerify))
            .with_no_client_auth();
        TlsConnector::from(Arc::new(config))
    }

    /// Certificate verifier that accepts all certificates (testing only).
    #[derive(Debug)]
    struct NoVerify;

    impl rustls::client::danger::ServerCertVerifier for NoVerify {
        fn verify_server_cert(
            &self,
            _end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &rustls_pki_types::ServerName<'_>,
            _ocsp_response: &[u8],
            _now: rustls_pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            _message: &[u8],
            _cert: &CertificateDer<'_>,
            _dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }

        fn verify_tls13_signature(
            &self,
            _message: &[u8],
            _cert: &CertificateDer<'_>,
            _dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }

        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            rustls::crypto::aws_lc_rs::default_provider()
                .signature_verification_algorithms
                .supported_schemes()
        }
    }
}
