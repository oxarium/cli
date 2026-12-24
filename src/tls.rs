//! TLS settings shared by the HTTP client (ureq) and the tunnel's WebSocket
//! connections (tokio-rustls), so both trust and negotiate the same way:
//!
//! - crypto provider aws-lc-rs, hybrid post-quantum key exchange
//!   (X25519MLKEM768) preferred (rustls feature `prefer-post-quantum`);
//! - TLS 1.2 and 1.3;
//! - the Mozilla root store compiled in (`webpki-roots`), no platform store; or,
//!   when `OXA_CA_FILE` names a PEM file (the CA of a self-hosted server's own
//!   certificate), only the certificates in that file, as curl's `--cacert`;
//! - SNI on, no client certificate.
//!
//! This mirrors what ureq builds from `TlsConfig` (`RootCerts::WebPki` plus our
//! provider). The WebSocket config additionally offers ALPN `http/1.1`, since
//! an upgrade is an HTTP/1.1 request and must not be negotiated to HTTP/2.

use std::sync::Arc;

use rustls::crypto::CryptoProvider;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;

use crate::brand;
use crate::error::{Error, Result};

/// `OXA_CA_FILE`: the certificates to trust instead of the compiled-in roots.
pub fn ca_file() -> Result<Option<Vec<CertificateDer<'static>>>> {
    let Some(path) = brand::env_value("CA_FILE") else { return Ok(None) };
    let name = brand::env_var("CA_FILE");
    let pem = std::fs::read(&path).map_err(|e| Error::io(&format!("cannot read {name} ({path})"), &e))?;
    let certs = parse_ca(&pem).map_err(|why| Error::config(format!("{name} ({path}): {why}")))?;
    Ok(Some(certs))
}

fn parse_ca(pem: &[u8]) -> std::result::Result<Vec<CertificateDer<'static>>, &'static str> {
    let certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_slice_iter(pem).collect::<std::result::Result<_, _>>().map_err(|_| "not a PEM file")?;
    if certs.is_empty() {
        return Err("no certificate in it (a PEM file with BEGIN CERTIFICATE)");
    }
    Ok(certs)
}

/// The crypto provider of every TLS connection the CLI makes.
pub fn crypto_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// Client configuration for WebSocket (HTTP/1.1 upgrade) connections.
pub fn websocket_client_config() -> Result<Arc<rustls::ClientConfig>> {
    let roots = match ca_file()? {
        None => rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() },
        Some(certs) => {
            let mut store = rustls::RootCertStore::empty();
            let (_, refused) = store.add_parsable_certificates(certs);
            if store.is_empty() || refused > 0 {
                return Err(Error::config(format!(
                    "{} holds a certificate that is not valid",
                    brand::env_var("CA_FILE")
                )));
            }
            store
        }
    };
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
    fn a_ca_file_holds_certificates() {
        assert!(parse_ca(b"").is_err());
        assert!(parse_ca(b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n").is_err());
        let one = "-----BEGIN CERTIFICATE-----\nMAMCAQA=\n-----END CERTIFICATE-----\n";
        assert_eq!(parse_ca(one.as_bytes()).map(|c| c.len()), Ok(1));
        assert_eq!(parse_ca(format!("{one}{one}").as_bytes()).map(|c| c.len()), Ok(2));
    }

    #[test]
    fn websocket_config_matches_the_http_client() {
        let config = websocket_client_config().unwrap();
        assert!(config.enable_sni);
        assert_eq!(config.alpn_protocols, vec![b"http/1.1".to_vec()]);
        assert!(!config.client_auth_cert_resolver.has_certs());
    }
}
