//! TLS settings shared by the HTTP client (ureq) and the tunnel's WebSocket
//! connections (tokio-rustls), so both trust and negotiate the same way:
//!
//! - crypto provider aws-lc-rs, hybrid post-quantum key exchange
//!   (X25519MLKEM768) preferred (rustls feature `prefer-post-quantum`);
//! - TLS 1.2 and 1.3;
//! - the Mozilla root store compiled in (`webpki-roots`), no platform store;
//! - SNI on, no client certificate.
//!
//! This mirrors what ureq builds from `TlsConfig` (`RootCerts::WebPki` plus our
//! provider). The WebSocket config additionally offers ALPN `http/1.1`, since
//! an upgrade is an HTTP/1.1 request and must not be negotiated to HTTP/2.

use std::sync::Arc;

use rustls::crypto::CryptoProvider;

use crate::error::{Error, Result};

/// The crypto provider of every TLS connection the CLI makes.
pub fn crypto_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// Client configuration for WebSocket (HTTP/1.1 upgrade) connections.
pub fn websocket_client_config() -> Result<Arc<rustls::ClientConfig>> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let mut config = rustls::ClientConfig::builder_with_provider(crypto_provider())
        .with_protocol_versions(rustls::ALL_VERSIONS)
        .map_err(|e| Error::config(format!("cannot set up TLS: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_quantum_key_exchange_is_preferred() {
        let provider = crypto_provider();
        let first = provider.kx_groups.first().map(|g| g.name());
        assert_eq!(first, Some(rustls::NamedGroup::X25519MLKEM768));
    }

    #[test]
    fn websocket_config_matches_the_http_client() {
        let config = websocket_client_config().unwrap();
        assert!(config.enable_sni);
        assert_eq!(config.alpn_protocols, vec![b"http/1.1".to_vec()]);
        assert!(!config.client_auth_cert_resolver.has_certs());
    }
}
