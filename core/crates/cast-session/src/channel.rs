//! TLS transport for CASTV2.
//!
//! Cast devices present self-signed certificates, so the web PKI cannot validate them. Trust is
//! therefore per device: the first connection records the SHA-256 of the leaf certificate and
//! later connections must present the same one ([`PinPolicy::Pinned`]). This verifier is private
//! to this module and is never used for any other connection.

use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use bytes::BytesMut;
use cast_proto::{CastMessage, FrameCodec};
use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::CryptoProvider,
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc,
    task::AbortHandle,
};
use tokio_rustls::TlsConnector;

use crate::error::SessionError;

/// How to treat the device certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinPolicy {
    /// Accept whatever the device presents and report its fingerprint.
    TrustOnFirstUse,
    /// Accept only a certificate with this SHA-256 fingerprint.
    Pinned([u8; 32]),
}

/// Longest a single outbound frame may take to leave the socket before the peer is considered
/// stalled.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
struct PinVerifier {
    policy: PinPolicy,
    provider: Arc<CryptoProvider>,
    seen: Mutex<Option<[u8; 32]>>,
    mismatch: AtomicBool,
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fingerprint: [u8; 32] = Sha256::digest(end_entity.as_ref()).into();
        if let PinPolicy::Pinned(expected) = self.policy
            && !bool::from(expected.ct_eq(&fingerprint))
        {
            self.mismatch.store(true, Ordering::SeqCst);
            return Err(rustls::Error::General("pin mismatch".into()));
        }
        *self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(fingerprint);
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// An open, framed TLS connection. Dropping it closes the socket.
#[derive(Debug)]
pub struct Connection {
    /// Outbound messages. The writer task encodes and flushes them.
    pub tx: mpsc::Sender<CastMessage>,
    /// Inbound messages. Closes when the connection ends.
    pub rx: mpsc::Receiver<CastMessage>,
    /// SHA-256 of the device leaf certificate.
    pub fingerprint: [u8; 32],
    error: Arc<OnceLock<SessionError>>,
    tasks: [AbortHandle; 2],
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.tasks.iter().for_each(AbortHandle::abort);
    }
}

impl Connection {
    /// Why the connection ended, when the reader or writer knows (garbage frames, stalled
    /// writes). `None` means a plain close.
    pub fn failure(&self) -> Option<SessionError> {
        self.error.get().cloned()
    }

    /// Connects and completes the TLS handshake within `timeout`.
    pub async fn connect(
        host: Ipv4Addr,
        port: u16,
        policy: PinPolicy,
        timeout: Duration,
    ) -> Result<Self, SessionError> {
        tokio::time::timeout(timeout, Self::connect_inner(host, port, policy))
            .await
            .map_err(|_| SessionError::Unreachable(format!("timed out after {timeout:?}")))?
    }

    async fn connect_inner(
        host: Ipv4Addr,
        port: u16,
        policy: PinPolicy,
    ) -> Result<Self, SessionError> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let verifier = Arc::new(PinVerifier {
            policy,
            provider: provider.clone(),
            seen: Mutex::new(None),
            mismatch: AtomicBool::new(false),
        });
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| SessionError::Tls(e.to_string()))?
            .dangerous()
            .with_custom_certificate_verifier(verifier.clone())
            .with_no_client_auth();

        let tcp = TcpStream::connect(SocketAddr::from((host, port)))
            .await
            .map_err(|e| SessionError::Unreachable(e.to_string()))?;
        tcp.set_nodelay(true)
            .map_err(|e| SessionError::Unreachable(e.to_string()))?;
        let tls = TlsConnector::from(Arc::new(config))
            .connect(ServerName::IpAddress(host.into()), tcp)
            .await
            .map_err(|e| {
                if verifier.mismatch.load(Ordering::SeqCst) {
                    SessionError::PinMismatch
                } else {
                    SessionError::Tls(e.to_string())
                }
            })?;
        let fingerprint = verifier
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ok_or_else(|| SessionError::Tls("no certificate presented".into()))?;

        let (mut reader, mut writer) = tokio::io::split(tls);
        let (in_tx, rx) = mpsc::channel::<CastMessage>(64);
        let (tx, mut out_rx) = mpsc::channel::<CastMessage>(64);

        let error = Arc::new(OnceLock::new());
        let read_error = error.clone();
        let write_error = error.clone();
        let read_task = tokio::spawn(async move {
            let mut buf = BytesMut::with_capacity(4096);
            loop {
                match FrameCodec::decode(&mut buf) {
                    Ok(Some(msg)) => {
                        tracing::debug!(target: "cast_wire", "<- {} {} {}", msg.source_id, msg.namespace, msg.text().unwrap_or("<binary>"));
                        if in_tx.send(msg).await.is_err() {
                            return;
                        }
                    }
                    Ok(None) => match reader.read_buf(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {}
                    },
                    Err(e) => {
                        tracing::warn!("closing channel: {e}");
                        let _ = read_error.set(SessionError::Protocol(e.to_string()));
                        return;
                    }
                }
            }
        });
        let write_task = tokio::spawn(async move {
            let mut buf = BytesMut::new();
            while let Some(msg) = out_rx.recv().await {
                tracing::debug!(target: "cast_wire", "-> {} {} {}", msg.destination_id, msg.namespace, msg.text().unwrap_or("<binary>"));
                buf.clear();
                if let Err(e) = FrameCodec::encode(&msg, &mut buf) {
                    let _ = write_error.set(SessionError::Protocol(e.to_string()));
                    return;
                }
                match tokio::time::timeout(WRITE_TIMEOUT, writer.write_all(&buf)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => return,
                    Err(_) => {
                        let _ = write_error.set(SessionError::Unreachable("write stalled".into()));
                        return;
                    }
                }
            }
            let _ = writer.shutdown().await;
        });

        Ok(Self {
            tx,
            rx,
            fingerprint,
            error,
            tasks: [read_task.abort_handle(), write_task.abort_handle()],
        })
    }
}
