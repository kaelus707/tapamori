//! Opt-in HTTPS: a local CA (created once, so an iPad installs it once) and a short-lived server certificate
//! signed by it, made in memory and rebuilt when the PC's LAN addresses change.
use std::{
    fmt,
    io::{self, Write},
    net::{IpAddr, Ipv4Addr},
    path::Path,
    sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex},
    time::{Duration, Instant},
};

use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType, ExtendedKeyUsagePurpose,
    GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose, NameConstraints, SanType,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

const CA_CRT: &str = "tapamori-ca.crt";
const CA_KEY: &str = "tapamori-ca.key";
const CA_DAYS: i64 = 3650;
/// Apple rejects server certificates valid for more than 398 days.
const LEAF_DAYS: i64 = 397;
const CHECK_EVERY: Duration = Duration::from_secs(30);

pub struct Ca {
    cert_der: Vec<u8>,
    key: KeyPair,
}

impl Ca {
    pub fn cert_der(&self) -> &[u8] {
        &self.cert_der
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

/// Name constraints of the CA: the private IPv4 ranges a LAN uses, CGNAT (Tailscale), loopback.
const PERMITTED_NETS: [([u8; 4], u8); 5] =
    [([10, 0, 0, 0], 8), ([172, 16, 0, 0], 12), ([192, 168, 0, 0], 16), ([100, 64, 0, 0], 10), ([127, 0, 0, 0], 8)];

fn permitted_ip(ip: Ipv4Addr) -> bool {
    PERMITTED_NETS.iter().any(|(net, bits)| {
        let mask = u32::MAX << (32 - u32::from(*bits));
        u32::from(ip) & mask == u32::from(Ipv4Addr::from(*net))
    })
}

/// Drops addresses outside the CA's constraints (a certificate listing one would make iOS reject the chain).
fn keep_permitted(ips: &[Ipv4Addr]) -> Vec<Ipv4Addr> {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    let kept: Vec<Ipv4Addr> = ips.iter().copied().filter(|ip| permitted_ip(*ip)).collect();
    if kept.len() != ips.len() && !LOGGED.swap(true, Ordering::Relaxed) {
        crate::logln!("[tls] ignoring LAN addresses outside the private ranges the certificate may cover");
    }
    kept
}

/// The CA's certificate parameters. pathLen 0 and name constraints: a stolen CA key can only vouch for
/// private addresses and `localhost`. The PC name is not a constraint: a single-label name such as "app"
/// would let the CA sign for a whole top-level domain. It is only in the common name.
fn ca_params(pc_name: &str) -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, format!("Tapamori Local CA ({pc_name})"));
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let mut permitted: Vec<GeneralSubtree> = PERMITTED_NETS
        .iter()
        .map(|(net, bits)| GeneralSubtree::IpAddress(CidrSubnet::from_addr_prefix(IpAddr::from(*net), *bits)))
        .collect();
    permitted.push(GeneralSubtree::DnsName("localhost".to_owned()));
    // rcgen writes this extension as critical.
    params.name_constraints = Some(NameConstraints { permitted_subtrees: permitted, excluded_subtrees: vec![] });
    let now = OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + time::Duration::days(CA_DAYS);
    params
}

/// The permitted subtrees a Tapamori CA must carry, as `describe` prints them.
fn expected_subtrees() -> Vec<String> {
    let mut all: Vec<String> = PERMITTED_NETS
        .iter()
        .map(|(net, bits)| {
            let mask = (u32::MAX << (32 - u32::from(*bits))).to_be_bytes();
            format!("ip {net:?} {mask:?}")
        })
        .collect();
    all.push("dns localhost".to_owned());
    all
}

fn describe(name: &x509_parser::extensions::GeneralName<'_>) -> String {
    use x509_parser::extensions::GeneralName::{DNSName, IPAddress};
    match name {
        IPAddress(b) if b.len() == 8 => format!("ip {:?} {:?}", &b[..4], &b[4..]),
        DNSName(d) => format!("dns {}", d.to_ascii_lowercase()),
        other => format!("{other:?}"),
    }
}

/// Reads the CA from `dir`. A missing pair, one that does not verify, or one that an untrusted account owns
/// is replaced by a new one; any other read error (a sharing violation, say) fails, so a valid CA is not lost.
pub fn load_or_create_ca(dir: &Path, pc_name: &str) -> io::Result<Ca> {
    create_or_load(dir, pc_name, crate::acl::create_unlogged)
}

/// `load_or_create_ca` with the file creation injectable, so a failing ACL can be tested.
fn create_or_load(
    dir: &Path,
    pc_name: &str,
    create: impl Fn(&Path) -> io::Result<(std::fs::File, io::Result<()>)>,
) -> io::Result<Ca> {
    if let Some(ca) = load_ca(dir)? {
        return Ok(ca);
    }
    let key = KeyPair::generate().map_err(other)?;
    let cert = ca_params(pc_name).self_signed(&key).map_err(other)?;
    // The key goes into a file only once its owner-only ACL is set; otherwise HTTPS cannot start.
    let key_path = dir.join(CA_KEY);
    let (mut file, acl) = create(&key_path)?;
    if let Err(error) = acl {
        drop(file);
        let _ = std::fs::remove_file(&key_path);
        return Err(error);
    }
    file.write_all(key.serialize_pem().as_bytes())?;
    drop(file);
    let cert_path = dir.join(CA_CRT);
    crate::acl::create_unlogged(&cert_path)?.0.write_all(cert.pem().as_bytes())?;
    Ca::from_parts(cert.der().to_vec(), key).ok_or_else(|| other("the new CA is not usable"))
}

/// `Ok(None)` for a missing, untrusted or unparsable pair; `Err` for any other I/O error.
fn load_ca(dir: &Path) -> io::Result<Option<Ca>> {
    let read = |name: &str| match crate::acl::read_owned(&dir.join(name)) {
        Ok(text) => Ok(Some(text)),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidData) => {
            Ok(None)
        }
        Err(e) => Err(e),
    };
    let (Some(cert_pem), Some(key_pem)) = (read(CA_CRT)?, read(CA_KEY)?) else { return Ok(None) };
    let (Ok(key), Some(der)) = (KeyPair::from_pem(&key_pem), pem_to_der(&cert_pem)) else { return Ok(None) };
    Ok(Ca::from_parts(der, key))
}

impl Ca {
    /// Accepts the pair only if the certificate is a self-signed Tapamori CA of exactly the expected shape
    /// whose public key is this key's (a CA of an earlier build, or a planted one, is replaced).
    fn from_parts(cert_der: Vec<u8>, key: KeyPair) -> Option<Ca> {
        let (rest, cert) = x509_parser::parse_x509_certificate(&cert_der).ok()?;
        if !rest.is_empty() || cert.tbs_certificate.subject_pki.subject_public_key.data.as_ref() != key.public_key_raw() {
            return None;
        }
        cert.verify_signature(None).ok()?;
        let bc = cert.basic_constraints().ok()??;
        if !bc.value.ca || bc.value.path_len_constraint != Some(0) {
            return None;
        }
        let nc = cert.name_constraints().ok()??;
        let permitted: Vec<String> = nc.value.permitted_subtrees.as_ref()?.iter().map(|s| describe(&s.base)).collect();
        if !nc.critical || nc.value.excluded_subtrees.is_some() || permitted != expected_subtrees() {
            return None;
        }
        Issuer::from_ca_cert_der(&CertificateDer::from(cert_der.as_slice()), &key).ok()?;
        Some(Ca { cert_der, key })
    }
}

/// The DER bytes of the first `CERTIFICATE` block of a PEM file.
fn pem_to_der(pem: &str) -> Option<Vec<u8>> {
    use rustls::pki_types::pem::PemObject;
    CertificateDer::from_pem_slice(pem.as_bytes()).ok().map(|der| der.to_vec())
}

/// A server certificate for every permitted LAN address, loopback and `localhost`, signed by `ca`.
pub fn server_config(ca: &Ca, ips: &[Ipv4Addr]) -> Result<Arc<rustls::ServerConfig>, String> {
    let (leaf, key) = make_leaf(ca, ips)?;
    // The ring provider is passed explicitly: no process-wide default is installed.
    let config = rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(vec![leaf], key)
        .map_err(|e| e.to_string())?;
    Ok(Arc::new(config))
}

fn make_leaf(ca: &Ca, ips: &[Ipv4Addr]) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), String> {
    let e = |e: rcgen::Error| e.to_string();
    let leaf_key = KeyPair::generate().map_err(e)?;
    let mut params = CertificateParams::default();
    let mut all = keep_permitted(ips);
    all.push(Ipv4Addr::LOCALHOST);
    all.sort();
    all.dedup();
    params.subject_alt_names = all.into_iter().map(|ip| SanType::IpAddress(IpAddr::V4(ip))).collect();
    params.subject_alt_names.push(SanType::DnsName("localhost".try_into().map_err(e)?));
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
    pub fn new(ca: Ca, ip_source: Box<dyn Fn() -> Vec<Ipv4Addr> + Send + Sync>) -> Result<Self, String> {
        Self::with_interval(ca, ip_source, CHECK_EVERY)
    }

    pub fn with_interval(
        ca: Ca,
        ip_source: Box<dyn Fn() -> Vec<Ipv4Addr> + Send + Sync>,
        interval: Duration,
    ) -> Result<Self, String> {
        let ips = sorted(ip_source());
        let config = server_config(&ca, &ips)?;
        let state = Mutex::new(CacheState { ips, config, checked: Instant::now() });
        Ok(Self { ca, ip_source, interval, state })
    }

    pub fn config(&self) -> Arc<rustls::ServerConfig> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.checked.elapsed() >= self.interval {
            state.checked = Instant::now();
            let ips = sorted((self.ip_source)());
            if ips != state.ips {
                // A failed rebuild keeps the old certificate and is tried again at the next check.
                if let Ok(config) = server_config(&self.ca, &ips) {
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

    /// The CA certificate an iPad installs.
    pub fn ca_der(&self) -> &[u8] {
        self.ca.cert_der()
    }
}

/// The CA in `dir` (made on first use) and a certificate for this PC's current LAN addresses.
pub fn cert_cache(dir: &Path) -> Result<CertCache, String> {
    let ca = load_or_create_ca(dir, &pc_name()).map_err(|e| e.to_string())?;
    CertCache::new(ca, Box::new(crate::lan::lan_ips))
}

/// The Windows computer name, for the CA's common name only.
fn pc_name() -> String {
    let name: String =
        std::env::var("COMPUTERNAME").unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    if name.is_empty() { "localhost".to_owned() } else { name }
}
fn sorted(ips: Vec<Ipv4Addr>) -> Vec<Ipv4Addr> {
    let mut ips = keep_permitted(&ips);
    ips.sort();
    ips.dedup();
    ips
}

/// SHA-256 of a DER certificate as "AB CD ..", the form iOS shows under More Details.
pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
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
    fn fingerprint_is_upper_hex_pairs() {
        assert_eq!(
            fingerprint(b"abc"),
            "BA 78 16 BF 8F 01 CF EA 41 41 40 DE 5D AE 22 23 B0 03 61 A3 96 17 7A 9C B4 10 FF 61 F2 00 15 AD"
        );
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
    fn failed_key_acl_writes_no_key_and_fails() {
        let dir = temp_dir();
        let failing = |p: &Path| {
            let (file, _) = crate::acl::create_unlogged(p)?;
            Ok((file, Err(io::Error::new(io::ErrorKind::PermissionDenied, "acl"))))
        };
        assert!(create_or_load(&dir, "PC", failing).is_err());
        assert!(!dir.join(CA_KEY).exists());
        assert!(!dir.join(CA_CRT).exists());
    }

    #[test]
    fn permitted_ranges() {
        for ok in [[10, 1, 2, 3], [172, 31, 255, 1], [192, 168, 1, 5], [100, 100, 1, 1], [127, 0, 0, 1]] {
            assert!(permitted_ip(Ipv4Addr::from(ok)), "{ok:?}");
        }
        for bad in [[8, 8, 8, 8], [172, 32, 0, 1], [100, 128, 0, 1], [169, 254, 1, 1], [192, 169, 0, 1]] {
            assert!(!permitted_ip(Ipv4Addr::from(bad)), "{bad:?}");
        }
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
        let (der, _) = make_leaf(&ca, &[Ipv4Addr::new(192, 168, 1, 5), Ipv4Addr::new(8, 8, 8, 8)]).unwrap();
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
        for want in ["192.168.1.5", "127.0.0.1", "localhost"] {
            assert!(sans.iter().any(|s| s == want), "{want} missing in {sans:?}");
        }
        assert_eq!(sans.len(), 3, "unexpected SANs {sans:?}");
        assert!(!sans.iter().any(|s| s == "8.8.8.8"), "public IP leaked into {sans:?}");
        let now = OffsetDateTime::now_utc().unix_timestamp();
        assert!(cert.validity().not_before.timestamp() <= now);
        assert!(cert.extended_key_usage().unwrap().unwrap().value.server_auth);
        let v = cert.validity();
        assert!(v.not_after.timestamp() - v.not_before.timestamp() <= 397 * 86400);
        let (_, ca_cert) = parse_x509_certificate(ca.cert_der()).unwrap();
        assert_eq!(cert.issuer(), ca_cert.subject());
        assert!(ca_cert.subject().to_string().contains("Tapamori Local CA (MYPC)"));
        assert!(ca_cert.is_ca());
        assert!(ca_cert.validity().not_before.timestamp() <= now);
        assert!(ca_cert.key_usage().unwrap().unwrap().value.key_cert_sign());
        assert_eq!(ca_cert.basic_constraints().unwrap().unwrap().value.path_len_constraint, Some(0));
        let nc = ca_cert.name_constraints().unwrap().unwrap();
        assert!(nc.critical);
        let subtrees: Vec<String> =
            nc.value.permitted_subtrees.as_ref().unwrap().iter().map(|s| describe(&s.base)).collect();
        assert_eq!(subtrees, expected_subtrees());
        assert_eq!(subtrees.len(), 6); // five ranges and localhost, no PC name
        assert!(nc.value.excluded_subtrees.is_none());
    }

    #[test]
    fn cert_with_the_public_key_only_inside_it_is_rejected() {
        let a = KeyPair::generate().unwrap();
        let b = KeyPair::generate().unwrap();
        // Valid in every other way and signed by b, with a's public key bytes tucked into an extension.
        let mut params = ca_params("PC");
        params.custom_extensions.push(rcgen::CustomExtension::from_oid_content(&[1, 3, 6, 1, 4, 1, 99999, 1], a.public_key_raw().to_vec()));
        let cert = params.self_signed(&b).unwrap();
        assert!(cert.der().windows(a.public_key_raw().len()).any(|w| w == a.public_key_raw()));
        assert!(Ca::from_parts(cert.der().to_vec(), a).is_none());
        assert!(Ca::from_parts(cert.der().to_vec(), b).is_some());
    }

    #[test]
    fn cert_with_a_broken_signature_is_rejected() {
        let key = KeyPair::generate().unwrap();
        let mut der = ca_params("PC").self_signed(&key).unwrap().der().to_vec();
        assert!(Ca::from_parts(der.clone(), KeyPair::from_pem(&key.serialize_pem()).unwrap()).is_some());
        *der.last_mut().unwrap() ^= 1;
        assert!(Ca::from_parts(der, key).is_none());
    }

    #[test]
    fn ca_with_other_name_constraints_is_replaced() {
        let dir = temp_dir();
        let key = KeyPair::generate().unwrap();
        let mut params = ca_params("PC");
        params.name_constraints.as_mut().unwrap().permitted_subtrees.push(GeneralSubtree::DnsName("app".into()));
        std::fs::write(dir.join(CA_CRT), params.self_signed(&key).unwrap().pem()).unwrap();
        std::fs::write(dir.join(CA_KEY), key.serialize_pem()).unwrap();
        let ca = load_or_create_ca(&dir, "PC").unwrap();
        assert_ne!(pem_to_der(&std::fs::read_to_string(dir.join(CA_CRT)).unwrap()).unwrap(), params.self_signed(&key).unwrap().der().to_vec());
        assert!(Ca::from_parts(ca.cert_der().to_vec(), KeyPair::from_pem(&std::fs::read_to_string(dir.join(CA_KEY)).unwrap()).unwrap()).is_some());
    }
    #[test]
    fn cert_cache_rebuilds_on_ip_change_only() {
        let dir = temp_dir();
        let ca = load_or_create_ca(&dir, "PC").unwrap();
        let step = Arc::new(AtomicU8::new(1));
        let s = step.clone();
        let source = Box::new(move || vec![Ipv4Addr::new(10, 0, 0, s.load(Ordering::SeqCst))]);
        let cache = CertCache::with_interval(ca, source, Duration::ZERO).unwrap();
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
        let cache = CertCache::new(ca, source).unwrap();
        let first = cache.config();
        step.store(2, Ordering::SeqCst);
        assert!(Arc::ptr_eq(&first, &cache.config()));
    }

    #[tokio::test]
    async fn tls_handshake_with_ca_root_succeeds() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = temp_dir();
        let ca = load_or_create_ca(&dir, "PC").unwrap();
        let server = tokio_rustls::TlsAcceptor::from(server_config(&ca, &[]).unwrap());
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
