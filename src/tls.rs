//! TLS for IRC connections (rustls, ring): public CAs (webpki roots), optional extra CA file
//! for private/self-signed networks, and an explicit "don't verify" switch for throw-away tests.

use anyhow::{Context, Result};
use std::path::PathBuf;
use std::sync::Arc;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::client::danger::{HandshakeSignatureValid, ServerCertVerifier};
use tokio_rustls::rustls::crypto::{CryptoProvider, ring};
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};

#[derive(Debug, Clone)]
pub struct TlsOpts {
    /// Verify the server certificate (default). `false` accepts ANY certificate: only for tests.
    pub verify: bool,
    /// Extra trusted CA / server certificate (PEM), e.g. for a private network.
    pub ca_file: Option<PathBuf>,
}

// The default provider is fine for IRC; the deprecation only concerns post-quantum key exchange.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

pub fn connector(opts: &TlsOpts) -> Result<TlsConnector> {
    let builder = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .context("TLS protocol versions")?;
    let cfg = if opts.verify {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        if let Some(path) = &opts.ca_file {
            let mut n = 0;
            for cert in CertificateDer::pem_file_iter(path)
                .with_context(|| format!("read tls_ca_file {}", path.display()))?
            {
                let cert = cert.with_context(|| format!("parse tls_ca_file {}", path.display()))?;
                roots
                    .add(cert)
                    .with_context(|| format!("tls_ca_file {}: bad certificate", path.display()))?;
                n += 1;
            }
            anyhow::ensure!(
                n > 0,
                "tls_ca_file {} contains no certificate",
                path.display()
            );
        }
        builder.with_root_certificates(roots).with_no_client_auth()
    } else {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAnything(provider())))
            .with_no_client_auth()
    };
    Ok(TlsConnector::from(Arc::new(cfg)))
}

/// Accepts every certificate (signatures are still parsed by rustls). Test use only.
#[derive(Debug)]
struct AcceptAnything(Arc<CryptoProvider>);

impl ServerCertVerifier for AcceptAnything {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<tokio_rustls::rustls::client::danger::ServerCertVerified, tokio_rustls::rustls::Error>
    {
        Ok(tokio_rustls::rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, tokio_rustls::rustls::Error> {
        tokio_rustls::rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, tokio_rustls::rustls::Error> {
        tokio_rustls::rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{Client, Endpoint};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;
    use tokio_rustls::rustls::ServerConfig;
    use tokio_rustls::rustls::pki_types::PrivateKeyDer;

    /// TLS IRC server with a fresh self-signed cert for "localhost". Returns (port, cert PEM).
    async fn tls_irc_server() -> (u16, String) {
        let ck = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let pem = ck.cert.pem();
        let key = PrivateKeyDer::try_from(ck.signing_key.serialize_der()).unwrap();
        let cfg = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![ck.cert.der().clone()], key)
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(cfg));
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = l.accept().await else {
                    return;
                };
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let (r, mut w) = tokio::io::split(tls);
                    let mut lines = BufReader::new(r).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if line.starts_with("NICK") {
                            let _ = w.write_all(b":s 001 me :welcome over tls\r\n").await;
                        }
                    }
                });
            }
        });
        (port, pem)
    }

    fn ep(port: u16, tls: Option<TlsOpts>) -> Endpoint {
        Endpoint {
            addr: format!("127.0.0.1:{port}"),
            host: "localhost".into(),
            tls,
        }
    }

    fn nicks() -> Vec<String> {
        vec!["me".to_string()]
    }

    #[tokio::test]
    async fn tls_with_trusted_ca_file_works() {
        let (port, pem) = tls_irc_server().await;
        let f = std::env::temp_dir().join(format!("xh-ca-{}.pem", std::process::id()));
        std::fs::write(&f, pem).unwrap();
        let o = TlsOpts {
            verify: true,
            ca_file: Some(f.clone()),
        };
        let c = Client::connect_to(&ep(port, Some(o)), &nicks())
            .await
            .unwrap();
        assert_eq!(c.nick, "me");
        let _ = std::fs::remove_file(f);
    }

    #[tokio::test]
    async fn self_signed_cert_is_rejected_by_default_with_a_helpful_error() {
        let (port, _pem) = tls_irc_server().await;
        let o = TlsOpts {
            verify: true,
            ca_file: None,
        };
        let e = Client::connect_to(&ep(port, Some(o)), &nicks())
            .await
            .err()
            .unwrap();
        let msg = format!("{e:#}");
        assert!(msg.contains("tls_ca_file"), "{msg}");
    }

    #[tokio::test]
    async fn verify_false_accepts_any_certificate() {
        let (port, _pem) = tls_irc_server().await;
        let o = TlsOpts {
            verify: false,
            ca_file: None,
        };
        assert!(
            Client::connect_to(&ep(port, Some(o)), &nicks())
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn wrong_host_name_is_rejected_even_with_the_right_ca() {
        let (port, pem) = tls_irc_server().await;
        let f = std::env::temp_dir().join(format!("xh-ca2-{}.pem", std::process::id()));
        std::fs::write(&f, pem).unwrap();
        let mut e = ep(
            port,
            Some(TlsOpts {
                verify: true,
                ca_file: Some(f.clone()),
            }),
        );
        e.host = "evil.example".into();
        assert!(Client::connect_to(&e, &nicks()).await.is_err());
        let _ = std::fs::remove_file(f);
    }

    #[tokio::test]
    async fn plain_client_against_tls_server_fails_instead_of_hanging_forever() {
        let (port, _pem) = tls_irc_server().await;
        let r = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            Client::connect_to(&ep(port, None), &nicks()),
        )
        .await;
        // either an error or still waiting (our 45 s cap) - but never a successful login
        assert!(r.is_err() || r.unwrap().is_err());
    }

    #[test]
    fn missing_or_empty_ca_file_is_an_error() {
        let o = TlsOpts {
            verify: true,
            ca_file: Some("/nonexistent/ca.pem".into()),
        };
        assert!(connector(&o).is_err());
        let f = std::env::temp_dir().join(format!("xh-empty-{}.pem", std::process::id()));
        std::fs::write(&f, "not a cert").unwrap();
        let o = TlsOpts {
            verify: true,
            ca_file: Some(f.clone()),
        };
        assert!(connector(&o).is_err());
        let _ = std::fs::remove_file(f);
    }
}
