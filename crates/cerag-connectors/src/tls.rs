//! TLS for connections to code hosts, object storage and Postgres (BP-22, BP-23; SEC-061 in transit).
//!
//! One client configuration for all of them: rustls with the ring provider, certificates checked by the
//! platform verifier (the operating system's trust store), plus an optional extra certificate
//! authority from a PEM file for private deployments. Plaintext is allowed only to loopback hosts,
//! unless a deployment explicitly opts in (a service mesh that terminates TLS for it).

use rustls::ClientConfig;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use std::path::Path;
use std::sync::Arc;

/// A TLS setup error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsError(pub String);

impl std::fmt::Display for TlsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TLS: {}", self.0)
    }
}

impl std::error::Error for TlsError {}

/// The crypto provider: ring.
pub fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Every certificate in a PEM file.
pub fn read_certs(path: &Path) -> Result<Vec<CertificateDer<'static>>, TlsError> {
    let certs = CertificateDer::pem_file_iter(path)
        .map_err(|e| TlsError(format!("{}: {e}", path.display())))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| TlsError(format!("{}: {e}", path.display())))?;
    if certs.is_empty() {
        return Err(TlsError(format!("{}: no certificates", path.display())));
    }
    Ok(certs)
}

/// A client configuration that trusts the platform's roots and, if given, the authorities in
/// `extra_ca` (a PEM file).
pub fn client_config(extra_ca: Option<&Path>) -> Result<ClientConfig, TlsError> {
    let extra = match extra_ca {
        Some(p) => read_certs(p)?,
        None => Vec::new(),
    };
    let provider = provider();
    let verifier = rustls_platform_verifier::Verifier::new_with_extra_roots(extra, provider.clone())
        .map_err(|e| TlsError(e.to_string()))?;
    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| TlsError(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth())
}

/// Whether a host name or address is this machine.
pub fn is_loopback(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    if h.eq_ignore_ascii_case("localhost") || h.ends_with(".localhost") {
        return true;
    }
    h.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_hosts() {
        for h in [
            "localhost",
            "127.0.0.1",
            "127.8.9.1",
            "[::1]",
            "::1",
            "minio.localhost",
        ] {
            assert!(is_loopback(h), "{h}");
        }
        for h in ["minio", "10.0.0.1", "s3.amazonaws.com", "localhost.example.com"] {
            assert!(!is_loopback(h), "{h}");
        }
    }

    #[test]
    fn a_missing_or_empty_ca_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(client_config(Some(&dir.path().join("none.pem"))).is_err());
        std::fs::write(dir.path().join("empty.pem"), "").unwrap();
        assert!(client_config(Some(&dir.path().join("empty.pem"))).is_err());
        assert!(client_config(None).is_ok());
    }
}
