//! Opt-in HTTPS: a local CA (created once, so an iPad installs it once) and a short-lived server certificate
//! signed by it, made in memory and rebuilt when the PC's LAN addresses change.
// Used from Task 8 (the sniffing listener): until then nothing outside the tests calls this module.
#![allow(dead_code)]
use std::{
    fmt,
    io::{self, Write},
    net::{IpAddr, Ipv4Addr},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer,
    KeyPair, KeyUsagePurpose, SanType,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use time::OffsetDateTime;

const CA_CRT: &str = "tapamori-ca.crt";
const CA_KEY: &str = "tapamori-ca.key";
const CA_DAYS: i64 = 3650;
/// Apple rejects server certificates valid for more than 398 days.
const LEAF_DAYS: i64 = 397;
const CHECK_EVERY: Duration = Duration::from_secs(30);

pub struct Ca {
    cert_pem: String,
    cert_der: Vec<u8>,
    key: KeyPair,
}

impl Ca {
    pub fn cert_der(&self) -> &[u8] {
        &self.cert_der
    }

    pub fn cert_pem(&self) -> &str {
        &self.cert_pem
    }
}

impl fmt::Debug for Ca {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ca").field("cert_der_len", &self.cert_der.len()).field("key", &"***").finish()
    }
}

// The ring provider has no post-quantum key exchange, which only aws-lc offers (it needs CMake and NASM).
#[allow(deprecated)]
pub(crate) fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn other(error: impl fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::Other, error.to_string())
}

/// Reads the CA from `dir`; a missing or broken pair (unreadable, or key and certificate not matching)
/// is replaced by a new one.
pub fn load_or_create_ca(dir: &Path, pc_name: &str) -> io::Result<Ca> {
    if let Some(ca) = load_ca(dir) {
        return Ok(ca);
    }
    let key = KeyPair::generate().map_err(other)?;
    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, format!("Tapamori Local CA ({pc_name})"));
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let now = OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + time::Duration::days(CA_DAYS);
    let cert = params.self_signed(&key).map_err(other)?;
    // The key first: a crash in between leaves a pair that does not match, which is recreated next time.
    crate::acl::create(&dir.join(CA_KEY))?.write_all(key.serialize_pem().as_bytes())?;
    std::fs::write(dir.join(CA_CRT), cert.pem())?;
    Ok(Ca { cert_pem: cert.pem(), cert_der: cert.der().to_vec(), key })
}


fn load_ca(dir: &Path) -> Option<Ca> {
    let cert_pem = std::fs::read_to_string(dir.join(CA_CRT)).ok()?;
    let key = KeyPair::from_pem(&std::fs::read_to_string(dir.join(CA_KEY)).ok()?).ok()?;
    let cert_der = rustls_pemfile_der(&cert_pem)?;
    // The certificate embeds its public key verbatim, so a key of another pair is not found in it.
    let public = key.public_key_raw();
    if !cert_der.windows(public.len()).any(|w| w == public) {
        return None;
    }
    Issuer::from_ca_cert_der(&CertificateDer::from(cert_der.as_slice()), &key).ok()?;
    Some(Ca { cert_pem, cert_der, key })
}

/// The DER bytes of the first `CERTIFICATE` block of a PEM file.
fn rustls_pemfile_der(pem: &str) -> Option<Vec<u8>> {
    use rustls::pki_types::pem::PemObject;
    CertificateDer::from_pem_slice(pem.as_bytes()).ok().map(|der| der.to_vec())
}

/// A server certificate for every LAN address, loopback, `localhost` and the PC name, signed by `ca`.
pub fn server_config(ca: &Ca, ips: &[Ipv4Addr], pc_name: &str) -> Result<Arc<rustls::ServerConfig>, String> {
    let (leaf, key) = make_leaf(ca, ips, pc_name)?;
    // The ring provider is passed explicitly: no process-wide default is installed.
    let config = rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(vec![leaf], key)
        .map_err(|e| e.to_string())?;
    Ok(Arc::new(config))
}

fn make_leaf(
    ca: &Ca,
    ips: &[Ipv4Addr],
    pc_name: &str,
) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), String> {
    let e = |e: rcgen::Error| e.to_string();
    let leaf_key = KeyPair::generate().map_err(e)?;
    let mut params = CertificateParams::default();
    let mut all: Vec<Ipv4Addr> = ips.to_vec();
    all.push(Ipv4Addr::LOCALHOST);
    all.sort();
    all.dedup();
    params.subject_alt_names = all.into_iter().map(|ip| SanType::IpAddress(IpAddr::V4(ip))).collect();
    for name in ["localhost", pc_name] {
        params.subject_alt_names.push(SanType::DnsName(name.try_into().map_err(e)?));
    }
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, "Tapamori");
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    let now = OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + time::Duration::days(LEAF_DAYS - 1);
    let issuer =
        Issuer::from_ca_cert_der(&CertificateDer::from(ca.cert_der.as_slice()), &ca.key).map_err(e)?;
    let leaf = params.signed_by(&leaf_key, &issuer).map_err(e)?;
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(leaf_key.serialize_der()));
    Ok((leaf.der().clone(), key))
}

/// The current server config, rebuilt when the LAN address set changes (looked at most every `interval`).
pub struct CertCache {
    ca: Ca,
    pc_name: String,
    ip_source: Box<dyn Fn() -> Vec<Ipv4Addr> + Send + Sync>,
    interval: Duration,
    state: Mutex<CacheState>,
}

struct CacheState {
    ips: Vec<Ipv4Addr>,
    config: Arc<rustls::ServerConfig>,
    checked: Instant,
}

impl CertCache {
    pub fn new(
        ca: Ca,
        pc_name: &str,
        ip_source: Box<dyn Fn() -> Vec<Ipv4Addr> + Send + Sync>,
    ) -> Result<Self, String> {
        Self::with_interval(ca, pc_name, ip_source, CHECK_EVERY)
    }

    pub fn with_interval(
        ca: Ca,
        pc_name: &str,
        ip_source: Box<dyn Fn() -> Vec<Ipv4Addr> + Send + Sync>,
        interval: Duration,
    ) -> Result<Self, String> {
        let ips = sorted(ip_source());
        let config = server_config(&ca, &ips, pc_name)?;
        let state = Mutex::new(CacheState { ips, config, checked: Instant::now() });
        Ok(Self { ca, pc_name: pc_name.to_string(), ip_source, interval, state })
    }

    pub fn config(&self) -> Arc<rustls::ServerConfig> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.checked.elapsed() >= self.interval {
            state.checked = Instant::now();
            let ips = sorted((self.ip_source)());
            if ips != state.ips {
                // A failed rebuild keeps the old certificate and is tried again at the next check.
                if let Ok(config) = server_config(&self.ca, &ips, &self.pc_name) {
                    state.ips = ips;
                    state.config = config;
                }
            }
        }
        state.config.clone()
    }
}

impl CertCache {
    /// An acceptor for one connection, with the current certificate.
    pub fn acceptor(&self) -> tokio_rustls::TlsAcceptor {
        tokio_rustls::TlsAcceptor::from(self.config())
    }
}

fn sorted(mut ips: Vec<Ipv4Addr>) -> Vec<Ipv4Addr> {
    ips.sort();
    ips.dedup();
    ips
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU8, Ordering};
    use x509_parser::{extensions::GeneralName, parse_x509_certificate};

    fn temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tapamori-tls-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn ca_is_created_once_and_reused() {
        let dir = temp_dir();
        let a = load_or_create_ca(&dir, "PC").unwrap();
        let b = load_or_create_ca(&dir, "OTHER").unwrap();
        assert_eq!(a.cert_der(), b.cert_der());
        assert!(dir.join(CA_KEY).exists());
        assert!(!format!("{a:?}").contains("PRIVATE"));
    }

    #[test]
    fn broken_pair_is_recreated() {
        let dir = temp_dir();
        let a = load_or_create_ca(&dir, "PC").unwrap();
        std::fs::write(dir.join(CA_KEY), KeyPair::generate().unwrap().serialize_pem()).unwrap();
        let b = load_or_create_ca(&dir, "PC").unwrap();
        assert_ne!(a.cert_der(), b.cert_der());
        assert_eq!(b.cert_der(), load_or_create_ca(&dir, "PC").unwrap().cert_der());
    }

    #[test]
    fn server_cert_has_sans_eku_and_validity() {
        let dir = temp_dir();
        let ca = load_or_create_ca(&dir, "MYPC").unwrap();
        let (der, _) = make_leaf(&ca, &[Ipv4Addr::new(192, 168, 1, 5)], "MYPC").unwrap();
        let (_, cert) = parse_x509_certificate(&der).unwrap();
        let sans: Vec<String> = cert
            .subject_alternative_name()
            .unwrap()
            .unwrap()
            .value
            .general_names
            .iter()
            .map(|n| match n {
                GeneralName::DNSName(d) => d.to_string(),
                GeneralName::IPAddress(b) => b.iter().map(|x| x.to_string()).collect::<Vec<_>>().join("."),
                other => format!("{other:?}"),
            })
            .collect();
        for want in ["192.168.1.5", "127.0.0.1", "localhost", "MYPC"] {
            assert!(sans.iter().any(|s| s == want), "{want} missing in {sans:?}");
        }
        assert!(cert.extended_key_usage().unwrap().unwrap().value.server_auth);
        let v = cert.validity();
        assert!(v.not_after.timestamp() - v.not_before.timestamp() <= 397 * 86400);
        let (_, ca_cert) = parse_x509_certificate(ca.cert_der()).unwrap();
        assert_eq!(cert.issuer(), ca_cert.subject());
        assert!(ca_cert.subject().to_string().contains("Tapamori Local CA (MYPC)"));
        assert!(ca_cert.is_ca());
    }

    #[test]
    fn cert_cache_rebuilds_on_ip_change_only() {
        let dir = temp_dir();
        let ca = load_or_create_ca(&dir, "PC").unwrap();
        let step = Arc::new(AtomicU8::new(1));
        let s = step.clone();
        let source = Box::new(move || vec![Ipv4Addr::new(10, 0, 0, s.load(Ordering::SeqCst))]);
        let cache = CertCache::with_interval(ca, "PC", source, Duration::ZERO).unwrap();
        let first = cache.config();
        assert!(Arc::ptr_eq(&first, &cache.config()));
        step.store(2, Ordering::SeqCst);
        assert!(!Arc::ptr_eq(&first, &cache.config()));
    }

    #[test]
    fn cert_cache_checks_at_most_every_interval() {
        let dir = temp_dir();
        let ca = load_or_create_ca(&dir, "PC").unwrap();
        let step = Arc::new(AtomicU8::new(1));
        let s = step.clone();
        let source = Box::new(move || vec![Ipv4Addr::new(10, 0, 0, s.load(Ordering::SeqCst))]);
        let cache = CertCache::new(ca, "PC", source).unwrap();
        let first = cache.config();
        step.store(2, Ordering::SeqCst);
        assert!(Arc::ptr_eq(&first, &cache.config()));
    }

    #[tokio::test]
    async fn tls_handshake_with_ca_root_succeeds() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = temp_dir();
        let ca = load_or_create_ca(&dir, "PC").unwrap();
        let server = tokio_rustls::TlsAcceptor::from(server_config(&ca, &[], "PC").unwrap());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut tls = server.accept(tcp).await.unwrap();
            tls.write_all(b"ok").await.unwrap();
            tls.shutdown().await.unwrap();
        });
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from(ca.cert_der().to_vec())).unwrap();
        let client = rustls::ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(client));
        let name = rustls::pki_types::ServerName::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST).into());
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut tls = connector.connect(name, tcp).await.unwrap();
        let mut got = String::new();
        let _ = tls.read_to_string(&mut got).await;
        assert_eq!(got, "ok");
        task.await.unwrap();
    }
}
