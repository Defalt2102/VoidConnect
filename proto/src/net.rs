//! QUIC with TLS 1.3 both ways. Certificates are self-signed; what counts is the fingerprint, which both
//! sides remember when pairing. The verifiers here only make sure that the peer owns its key.
use anyhow::{anyhow, Result};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{ring, verify_tls12_signature, verify_tls13_signature, CryptoProvider},
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    server::danger::{ClientCertVerified, ClientCertVerifier},
    DigitallySignedStruct, DistinguishedName, SignatureScheme,
};
use sha2::{Digest, Sha256};
// Post-quantum key exchange would need a C toolchain on every build machine, ring doesn't have it.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> { Arc::new(ring::default_provider()) }
use std::{net::{SocketAddr, UdpSocket}, sync::Arc, time::Duration};

const ALPN: &[u8] = b"voidconnect/1";

#[derive(Clone)]
pub struct Identity {
    pub cert: Vec<u8>,
    pub key: Vec<u8>,
}
impl Identity {
    pub fn new() -> Result<Self> {
        let c = rcgen::generate_simple_self_signed(vec!["voidconnect".to_string()])?;
        Ok(Self { cert: c.cert.der().to_vec(), key: c.key_pair.serialize_der() })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = (self.cert.len() as u32).to_le_bytes().to_vec();
        b.extend_from_slice(&self.cert);
        b.extend_from_slice(&self.key);
        b
    }
    pub fn from_bytes(b: &[u8]) -> Result<Self> {
        let bad = || anyhow!("the identity file is damaged");
        let n = u32::from_le_bytes(b.get(..4).ok_or_else(bad)?.try_into()?) as usize;
        let cert = b.get(4..4 + n).ok_or_else(bad)?.to_vec();
        let key = b.get(4 + n..).filter(|k| !k.is_empty()).ok_or_else(bad)?.to_vec();
        Ok(Self { cert, key })
    }
    pub fn fingerprint(&self) -> String { fingerprint(&self.cert) }
    fn pki(&self) -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>) {
        (vec![self.cert.clone().into()], PrivatePkcs8KeyDer::from(self.key.clone()).into())
    }
}
pub fn fingerprint(cert: &[u8]) -> String {
    Sha256::digest(cert).iter().map(|b| format!("{b:02x}")).collect()
}
pub fn peer_fingerprint(c: &quinn::Connection) -> Option<String> {
    let id = c.peer_identity()?.downcast::<Vec<CertificateDer<'static>>>().ok()?;
    Some(fingerprint(id.first()?))
}

#[derive(Debug)]
struct OwnsKey(Arc<CryptoProvider>);
impl ServerCertVerifier for OwnsKey {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { self.0.signature_verification_algorithms.supported_schemes() }
}
impl ClientCertVerifier for OwnsKey {
    fn root_hint_subjects(&self) -> &[DistinguishedName] { &[] }
    fn verify_client_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: UnixTime) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { self.0.signature_verification_algorithms.supported_schemes() }
}

fn transport() -> Arc<quinn::TransportConfig> {
    let mut t = quinn::TransportConfig::default();
    t.keep_alive_interval(Some(Duration::from_millis(2500)));
    t.max_idle_timeout(Some(Duration::from_secs(12).try_into().unwrap()));
    t.max_concurrent_bidi_streams(16u32.into());
    t.max_concurrent_uni_streams(4u32.into());
    // Wide windows, so that a far away server can still fill the line.
    t.stream_receive_window((8u32 << 20).into());
    t.receive_window((24u32 << 20).into());
    t.send_window(24 << 20);
    t.congestion_controller_factory(Arc::new(quinn::congestion::BbrConfig::default()));
    Arc::new(t)
}
pub fn server_config(id: &Identity) -> Result<quinn::ServerConfig> {
    let p = provider();
    let (cert, key) = id.pki();
    let mut tls = rustls::ServerConfig::builder_with_provider(p.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(OwnsKey(p)))
        .with_single_cert(cert, key)?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    // No early data, so nothing can be replayed. No tickets, so every connection shows its certificate.
    tls.max_early_data_size = 0;
    tls.send_tls13_tickets = 0;
    let mut c = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
    c.transport_config(transport());
    Ok(c)
}
pub fn client_config(id: &Identity) -> Result<quinn::ClientConfig> {
    let p = provider();
    let (cert, key) = id.pki();
    let mut tls = rustls::ClientConfig::builder_with_provider(p.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(OwnsKey(p)))
        .with_client_auth_cert(cert, key)?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.resumption = rustls::client::Resumption::disabled();
    let mut c = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    c.transport_config(transport());
    Ok(c)
}

/// A QUIC endpoint whose UDP socket we can also use ourselves, to open the way through a router.
#[derive(Clone)]
pub struct Node {
    pub ep: quinn::Endpoint,
    raw: Arc<UdpSocket>,
}
impl Node {
    /// `listen` for those who accept connections. IPv4, as that's what the relay and routers in between speak.
    pub fn new(id: &Identity, addr: SocketAddr, listen: bool) -> Result<Self> {
        let sock = roomy(addr)?;
        let raw = sock.try_clone()?;
        let server = if listen { Some(server_config(id)?) } else { None };
        let mut ep = quinn::Endpoint::new(quinn::EndpointConfig::default(), server, sock, Arc::new(quinn::TokioRuntime))?;
        ep.set_default_client_config(client_config(id)?);
        Ok(Self { ep, raw: Arc::new(raw) })
    }
    /// The first byte is 0, which QUIC never sends, so the other side's endpoint ignores it.
    pub fn poke(&self, to: SocketAddr, body: &[u8]) {
        let mut b = vec![0u8];
        b.extend_from_slice(body);
        let _ = self.raw.send_to(&b, to);
    }
    pub async fn dial(&self, to: SocketAddr, wait: Duration) -> Result<quinn::Connection> {
        match tokio::time::timeout(wait, self.ep.connect(to, "voidconnect")?).await {
            Ok(c) => Ok(c?),
            Err(_) => Err(anyhow!("It doesn’t answer.")),
        }
    }
}
/// A UDP socket with room for a whole picture. What the system gives by default overflows, and lost packets cost time.
pub fn roomy(addr: SocketAddr) -> Result<UdpSocket> {
    let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, Some(socket2::Protocol::UDP))?;
    let _ = s.set_recv_buffer_size(4 << 20);
    let _ = s.set_send_buffer_size(2 << 20);
    s.bind(&addr.into())?;
    s.set_nonblocking(true)?;
    Ok(s.into())
}
/// For the outer layer of a tunnel, which only has to look like any web site.
pub fn outer_client() -> Result<Arc<rustls::ClientConfig>> {
    let p = provider();
    let mut c = rustls::ClientConfig::builder_with_provider(p.clone()).with_protocol_versions(&[&rustls::version::TLS13])?.dangerous().with_custom_certificate_verifier(Arc::new(OwnsKey(p))).with_no_client_auth();
    c.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(c))
}
pub fn outer_server(id: &Identity) -> Result<Arc<rustls::ServerConfig>> {
    let (cert, key) = id.pki();
    let mut c = rustls::ServerConfig::builder_with_provider(provider()).with_protocol_versions(&[&rustls::version::TLS13])?.with_no_client_auth().with_single_cert(cert, key)?;
    c.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(c))
}
/// Host name or address, with or without a port.
pub async fn resolve(addr: &str, port: u16) -> Result<SocketAddr> {
    let a = addr.trim();
    let full = if a.contains(':') { a.to_string() } else { format!("{a}:{port}") };
    let none = || anyhow!("There is no address for “{a}”.");
    let found = tokio::net::lookup_host(&full).await.map_err(|_| none())?.find(|a| a.is_ipv4());
    found.ok_or_else(none)
}
