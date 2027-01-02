/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! TLS on a stream the egress already opened.
//!
//! Ordinary browsing trusts the Mozilla web PKI roots. A test runner may add a
//! certificate path or ask to ignore certificate errors. Those flags stay off
//! unless the caller sets them.

use std::io::{self, BufReader};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::task::{Context, Poll};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, Error as TlsError, SignatureScheme};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::types::TransportError;

/// Certificate policy for TLS fetches. Defaults keep ordinary browsing checks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TlsTrust {
    /// When true, accept the presented certificate without a trust check.
    pub ignore_certificate_errors: bool,
    /// Extra PEM roots, such as the Web Platform Tests CA.
    pub certificate_path: Option<PathBuf>,
}

static TLS_TRUST: RwLock<TlsTrust> = RwLock::new(TlsTrust {
    ignore_certificate_errors: false,
    certificate_path: None,
});

/// Install the process TLS trust policy. The next TLS handshake uses it.
pub fn set_tls_trust(trust: TlsTrust) {
    *TLS_TRUST
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = trust;
}

/// Snapshot of the TLS trust policy in force.
pub fn current_tls_trust() -> TlsTrust {
    TLS_TRUST
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Handshake result, including whether the server selected HTTP/2.
pub struct TlsSession<S> {
    pub stream: CloseNotifyEof<tokio_rustls::client::TlsStream<S>>,
    pub http2: bool,
}

/// Python HTTPS servers often close without a TLS close_notify. Treat that as EOF
/// so an HTTP/1.1 body with no Content-Length can still finish.
pub struct CloseNotifyEof<S> {
    inner: S,
}

impl<S> CloseNotifyEof<S> {
    fn new(inner: S) -> Self {
        Self { inner }
    }
}

fn missing_close_notify(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::UnexpectedEof
        || error
            .to_string()
            .contains("peer closed connection without sending TLS close_notify")
}

impl<S: AsyncRead + Unpin> AsyncRead for CloseNotifyEof<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match Pin::new(&mut self.inner).poll_read(cx, buf) {
            Poll::Ready(Err(error)) if missing_close_notify(&error) => Poll::Ready(Ok(())),
            other => other,
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for CloseNotifyEof<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

fn skip_certificate_checks(security_on: bool) -> bool {
    current_tls_trust().ignore_certificate_errors || !security_on
}

/// rustls client config for QUIC. HTTP/3 offers ALPN `h3` and uses TLS 1.3.
/// `security_on` is the HTTPS secure-session switch. Ordinary browsing leaves it on.
pub(crate) fn quic_rustls_client_config(
    security_on: bool,
) -> Result<rustls::ClientConfig, TransportError> {
    let trust = current_tls_trust();
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(path) = &trust.certificate_path {
        add_pem_roots(&mut roots, path)?;
    }

    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let builder = rustls::ClientConfig::builder_with_provider(provider.into())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;

    let mut config = if skip_certificate_checks(security_on) {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(IgnoreCertificateErrors))
            .with_no_client_auth()
    } else {
        builder.with_root_certificates(roots).with_no_client_auth()
    };
    config.alpn_protocols = vec![b"h3".to_vec()];
    Ok(config)
}

/// Map a rustls or name error to a certificate failure Servo can name.
pub(crate) fn certificate_error(error: impl std::fmt::Display) -> TransportError {
    TransportError::Certificate(error.to_string())
}

/// Terminate TLS on `stream`. `offer_http2` offers ALPN `h2` then `http/1.1`.
/// Certificate checks stay on unless the runner asked to ignore errors or the
/// matching HTTPS/WSS security switch is off.
pub async fn tls_connect<S>(
    stream: S,
    server_name: &str,
    offer_http2: bool,
) -> Result<TlsSession<S>, TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    tls_connect_with_security(stream, server_name, offer_http2, true).await
}

/// Same as [`tls_connect`], with the HTTPS or WSS security switch for this load.
pub async fn tls_connect_with_security<S>(
    stream: S,
    server_name: &str,
    offer_http2: bool,
    security_on: bool,
) -> Result<TlsSession<S>, TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let trust = current_tls_trust();
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(path) = &trust.certificate_path {
        add_pem_roots(&mut roots, path)?;
    }

    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let builder = rustls::ClientConfig::builder_with_provider(provider.into())
        .with_safe_default_protocol_versions()
        .map_err(certificate_error)?;

    let mut config = if skip_certificate_checks(security_on) {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(IgnoreCertificateErrors))
            .with_no_client_auth()
    } else {
        builder.with_root_certificates(roots).with_no_client_auth()
    };

    if offer_http2 {
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    } else {
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
    }

    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let name = ServerName::try_from(server_name.to_string()).map_err(certificate_error)?;
    let tls = connector
        .connect(name, stream)
        .await
        .map_err(certificate_error)?;
    let http2 = tls.get_ref().1.alpn_protocol() == Some(b"h2");
    Ok(TlsSession {
        stream: CloseNotifyEof::new(tls),
        http2,
    })
}

fn add_pem_roots(roots: &mut rustls::RootCertStore, path: &PathBuf) -> Result<(), TransportError> {
    let file = std::fs::File::open(path)
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    let mut reader = BufReader::new(file);
    let certs = rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    if certs.is_empty() {
        return Err(TransportError::ConnectionFailed(
            "certificate path contained no certificates".into(),
        ));
    }
    for cert in certs {
        roots
            .add(cert)
            .map_err(|error| TransportError::ConnectionFailed(error.to_string()))?;
    }
    Ok(())
}

#[derive(Debug)]
struct IgnoreCertificateErrors;

impl ServerCertVerifier for IgnoreCertificateErrors {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::aws_lc_rs::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}
