// SPDX-License-Identifier: ISC

//! TLS support for internet-facing servers.
//!
//! Provides certificate loading from PEM files and self-signed certificate
//! generation via `rcgen`. The [`TlsState`] wrapper around a
//! [`tokio_rustls::TlsAcceptor`] is cloneable and shared across all servers.

use std::io::Write as _;
use std::net::SocketAddr;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rustls::crypto::aws_lc_rs;
use rustls::{ClientConfig, ConfigBuilder, ServerConfig, WantsVerifier};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpStream;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

use urf_config::services::{self, TcpBinding, TlsConfig};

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

    /// The generated key pair did not serialize as a private key.
    #[error("the generated key is not a private key: {0}")]
    KeyDer(&'static str),

    #[error("cannot write {}: {source}", .path.display())]
    Write { path: PathBuf, source: std::io::Error },
}

pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum HandshakeError {
    #[error("TLS handshake failed: {0}")]
    Failed(#[from] std::io::Error),
    #[error("TLS handshake took longer than {0:?}")]
    TimedOut(Duration),
}

pub async fn accept_within(
    acceptor: &TlsAcceptor,
    stream: TcpStream,
    within: Duration,
) -> Result<TlsStream<TcpStream>, HandshakeError> {
    match tokio::time::timeout(within, acceptor.accept(stream)).await {
        Ok(done) => done.map_err(HandshakeError::Failed),
        Err(_) => Err(HandshakeError::TimedOut(within)),
    }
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

    #[must_use]
    pub fn offering(&self, protocols: &[&[u8]]) -> Self {
        let mut config = ServerConfig::clone(self.acceptor.config());
        config.alpn_protocols = protocols.iter().map(|protocol| protocol.to_vec()).collect();
        Self { acceptor: TlsAcceptor::from(Arc::new(config)) }
    }
}

/// Load a certificate chain and private key from PEM files.
pub fn load_from_pem(cert_path: &Path, key_path: &Path) -> Result<TlsState, TlsError> {
    if !cert_path.exists() {
        return Err(TlsError::CertNotFound(cert_path.display().to_string()));
    }
    if !key_path.exists() {
        return Err(TlsError::KeyNotFound(key_path.display().to_string()));
    }

    let certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_file_iter(cert_path)?.collect::<Result<Vec<_>, _>>()?;

    if certs.is_empty() {
        return Err(TlsError::NoCerts);
    }

    let key = PrivateKeyDer::from_pem_file(key_path)?;

    build_tls_state(certs, key)
}

struct SelfSigned {
    cert: rcgen::Certificate,
    key: rcgen::KeyPair,
}

impl SelfSigned {
    fn generate(hostname: &str) -> Result<Self, TlsError> {
        let mut params = rcgen::CertificateParams::new(vec![hostname.to_string()])?;
        params.distinguished_name.push(rcgen::DnType::CommonName, hostname);

        let key = rcgen::KeyPair::generate()?;
        let cert = params.self_signed(&key)?;
        Ok(Self { cert, key })
    }

    fn write(&self, files: &TlsConfig) -> Result<(), TlsError> {
        write_private(&files.cert, &self.cert.pem())?;
        write_private(&files.key, &self.key.serialize_pem())
    }
}

fn write_private(path: &Path, text: &str) -> Result<(), TlsError> {
    let replaced = match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path),
    };
    replaced
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .map_err(|source| TlsError::Write { path: path.to_owned(), source })
}

fn server() -> ConfigBuilder<ServerConfig, WantsVerifier> {
    ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("aws-lc-rs speaks TLS 1.2 and 1.3")
}

pub fn client() -> ConfigBuilder<ClientConfig, WantsVerifier> {
    ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("aws-lc-rs speaks TLS 1.2 and 1.3")
}

/// Build a [`TlsState`] from a certificate chain and private key.
fn build_tls_state(
    certs: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<TlsState, TlsError> {
    let config = server().with_no_client_auth().with_single_cert(certs, key)?;

    Ok(TlsState { acceptor: TlsAcceptor::from(Arc::new(config)) })
}

pub fn files(tls: Option<&urf_config::Tls>, directory: &Path) -> Option<TlsConfig> {
    Some(match tls? {
        urf_config::Tls::Pem { cert, key } => TlsConfig { cert: cert.clone(), key: key.clone() },
        urf_config::Tls::SelfSigned => {
            TlsConfig { cert: directory.join("tls-cert.pem"), key: directory.join("tls-key.pem") }
        }
    })
}

#[derive(Debug, thiserror::Error)]
#[error("{0}: tls asks for the station's certificate, and the station has none")]
pub struct NoStationCertificate(SocketAddr);

pub fn presented<'a>(
    binding: &'a TcpBinding,
    station: Option<&'a TlsConfig>,
) -> Result<Option<&'a TlsConfig>, NoStationCertificate> {
    match &binding.tls {
        None => Ok(None),
        Some(services::Tls::Own(own)) => Ok(Some(own)),
        Some(services::Tls::Station) => station.map(Some).ok_or(NoStationCertificate(binding.addr)),
    }
}

pub fn certificate(
    tls: Option<&urf_config::Tls>,
    hostname: &str,
    directory: &Path,
) -> Result<Option<TlsConfig>, TlsError> {
    let files = files(tls, directory);
    if let (Some(urf_config::Tls::SelfSigned), Some(files)) = (tls, &files) {
        SelfSigned::generate(hostname)?.write(files)?;
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_self_signed_produces_valid_state() {
        let state = testing::generate_self_signed("testnode").unwrap();
        let _clone = state.clone();
    }

    #[test]
    fn load_from_pem_errors_on_missing_cert() {
        let err =
            load_from_pem(Path::new("/nonexistent/cert.pem"), Path::new("/nonexistent/key.pem"));
        assert!(matches!(err, Err(TlsError::CertNotFound(_))));
    }

    #[test]
    fn load_from_pem_errors_on_missing_key() {
        let dir = tempfile::tempdir().unwrap();
        let cert = dir.path().join("cert.pem");
        std::fs::write(&cert, "dummy").unwrap();
        let err = load_from_pem(&cert, Path::new("/nonexistent/key.pem"));
        assert!(matches!(err, Err(TlsError::KeyNotFound(_))));
    }

    #[test]
    fn a_station_without_a_tls_section_has_no_certificate() {
        assert_eq!(certificate(None, "N7LEM", Path::new("/nonexistent")).unwrap(), None);
    }

    #[test]
    fn a_certificate_that_the_configuration_names_is_left_where_it_is() {
        let named = urf_config::Tls::Pem {
            cert: "/etc/urf/cert.pem".into(),
            key: "/etc/urf/key.pem".into(),
        };
        assert_eq!(
            certificate(Some(&named), "N7LEM", Path::new("/nonexistent")).unwrap(),
            Some(TlsConfig { cert: "/etc/urf/cert.pem".into(), key: "/etc/urf/key.pem".into() })
        );
    }

    #[test]
    fn a_self_signed_certificate_replaces_the_last_one_and_only_its_owner_can_read_the_key() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("tls-key.pem");
        std::fs::write(&key, "left by an earlier run").unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
        let files = certificate(Some(&urf_config::Tls::SelfSigned), "N7LEM", dir.path());
        let files = files.unwrap().unwrap();
        assert_eq!(files, TlsConfig { cert: dir.path().join("tls-cert.pem"), key: key.clone() });
        load_from_pem(&files.cert, &files.key).unwrap();
        assert_eq!(key.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn a_program_finds_the_stations_certificate_where_the_station_put_it() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(files(None, dir.path()), None);
        let named = urf_config::Tls::Pem {
            cert: "/etc/urf/cert.pem".into(),
            key: "/etc/urf/key.pem".into(),
        };
        assert_eq!(
            files(Some(&named), dir.path()),
            Some(TlsConfig { cert: "/etc/urf/cert.pem".into(), key: "/etc/urf/key.pem".into() })
        );
        let generated =
            certificate(Some(&urf_config::Tls::SelfSigned), "N7LEM", dir.path()).unwrap();
        assert_eq!(files(Some(&urf_config::Tls::SelfSigned), dir.path()), generated);
    }

    #[tokio::test]
    async fn tls_handshake_over_duplex() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let state = testing::generate_self_signed("localhost").unwrap();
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
        let packet = testing::trust_anything();
        let domain = rustls_pki_types::ServerName::try_from("localhost").unwrap();
        let mut client_stream = packet.connect(domain, client_io).await.unwrap();

        client_stream.write_all(b"hello").await.unwrap();
        let mut buf = [0u8; 64];
        let n = client_stream.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"world");

        server_task.await.unwrap();
    }
}

#[cfg(any(test, feature = "test-util"))]
pub mod testing {
    use std::sync::Arc;

    use rustls_pki_types::{CertificateDer, PrivateKeyDer};
    use tokio_rustls::TlsConnector;

    use super::{SelfSigned, TlsError, TlsState, build_tls_state};

    /// Generate a self-signed certificate for the given hostname.
    pub fn generate_self_signed(hostname: &str) -> Result<TlsState, TlsError> {
        let SelfSigned { cert, key } = SelfSigned::generate(hostname)?;

        let cert_der = CertificateDer::from(cert.der().to_vec());
        let key_der = PrivateKeyDer::try_from(key.serialize_der()).map_err(TlsError::KeyDer)?;

        build_tls_state(vec![cert_der], key_der)
    }

    pub fn trust_anything() -> TlsConnector {
        let config = super::client()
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
