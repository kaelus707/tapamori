//! One port for plain HTTP and TLS: each connection's first byte decides (0x16 starts a TLS handshake).
use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};

use axum::{extract::connect_info::Connected, serve::IncomingStream};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream, ToSocketAddrs},
    sync::{mpsc, watch},
};
use tokio_rustls::server::TlsStream;

use crate::tls::CertCache;

/// The first byte and the TLS handshake must each come within this, or the connection is dropped.
const SNIFF_TIMEOUT: Duration = Duration::from_secs(10);
const TLS_HANDSHAKE: u8 = 0x16;

/// The router's connect info: who is connected, and whether over TLS.
#[derive(Clone, Copy, Debug)]
pub struct Peer {
    pub addr: SocketAddr,
    pub tls: bool,
}

/// The server certificate, present once HTTPS was turned on (shared with the editor's save).
pub type Certs = Arc<Mutex<Option<Arc<CertCache>>>>;

pub enum TapIo {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

/// Accepts on its own task; a connection reaches `accept` only once it is sniffed (and handshaked).
pub struct TapListener {
    ready: mpsc::Receiver<(TapIo, Peer)>,
    local: SocketAddr,
}

impl TapListener {
    /// Binds now (so the caller sees `AddrInUse`); must run inside the runtime.
    pub async fn bind(addr: impl ToSocketAddrs, https: watch::Receiver<bool>, certs: Certs) -> io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let local = listener.local_addr()?;
        let (tx, ready) = mpsc::channel(64);
        tokio::spawn(accept_loop(listener, tx, https, certs));
        Ok(Self { ready, local })
    }
}

async fn accept_loop(listener: TcpListener, tx: mpsc::Sender<(TapIo, Peer)>, https: watch::Receiver<bool>, certs: Certs) {
    loop {
        let accepted = tokio::select! {
            _ = tx.closed() => return,
            accepted = listener.accept() => accepted,
        };
        let (tcp, addr) = match accepted {
            Ok(pair) => pair,
            // Like axum's own loop: a failed accept of one client is skipped; others (out of handles) wait a moment.
            Err(e) if matches!(e.kind(), io::ErrorKind::ConnectionAborted | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionRefused) => continue,
            Err(_) => {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let (tx, https, certs) = (tx.clone(), https.clone(), certs.clone());
        tokio::spawn(async move {
            if let Some(ready) = sniff(tcp, addr, &https, &certs).await {
                let _ = tx.send(ready).await;
            }
        });
    }
}

/// Plain HTTP passes as is; TLS is handshaked while `https` is on and a certificate exists, and dropped otherwise.
async fn sniff(tcp: TcpStream, addr: SocketAddr, https: &watch::Receiver<bool>, certs: &Certs) -> Option<(TapIo, Peer)> {
    let mut first = [0u8; 1];
    let n = tokio::time::timeout(SNIFF_TIMEOUT, tcp.peek(&mut first)).await.ok()?.ok()?;
    if n == 0 {
        return None;
    }
    if first[0] != TLS_HANDSHAKE {
        return Some((TapIo::Plain(tcp), Peer { addr, tls: false }));
    }
    if !*https.borrow() {
        return None;
    }
    let acceptor = certs.lock().unwrap_or_else(|p| p.into_inner()).as_ref()?.acceptor();
    let tls = tokio::time::timeout(SNIFF_TIMEOUT, acceptor.accept(tcp)).await.ok()?.ok()?;
    Some((TapIo::Tls(Box::new(tls)), Peer { addr, tls: true }))
}

impl axum::serve::Listener for TapListener {
    type Io = TapIo;
    type Addr = Peer;

    async fn accept(&mut self) -> (TapIo, Peer) {
        match self.ready.recv().await {
            Some(ready) => ready,
            // The accept task only ends when this listener is dropped, so this never resolves.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Peer> {
        Ok(Peer { addr: self.local, tls: false })
    }
}

impl Connected<IncomingStream<'_, TapListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, TapListener>) -> Self {
        *stream.remote_addr()
    }
}

/// Tests serve the router on a bare `TcpListener`: every connection is plain.
#[cfg(test)]
impl Connected<IncomingStream<'_, TcpListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, TcpListener>) -> Self {
        Peer { addr: *stream.remote_addr(), tls: false }
    }
}

impl AsyncRead for TapIo {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            TapIo::Plain(s) => Pin::new(s).poll_read(cx, buf),
            TapIo::Tls(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for TapIo {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            TapIo::Plain(s) => Pin::new(s).poll_write(cx, buf),
            TapIo::Tls(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_write_vectored(self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[io::IoSlice<'_>]) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            TapIo::Plain(s) => Pin::new(s).poll_write_vectored(cx, bufs),
            TapIo::Tls(s) => Pin::new(s).poll_write_vectored(cx, bufs),
        }
    }

    fn is_write_vectored(&self) -> bool {
        match self {
            TapIo::Plain(s) => s.is_write_vectored(),
            TapIo::Tls(s) => s.is_write_vectored(),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            TapIo::Plain(s) => Pin::new(s).poll_flush(cx),
            TapIo::Tls(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            TapIo::Plain(s) => Pin::new(s).poll_shutdown(cx),
            TapIo::Tls(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tls::{self, CertCache};
    use axum::{extract::ConnectInfo, routing::get, serve::Listener as _, Router};
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tapamori-listener-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A server answering `tls` or `plain` from the connect info; returns its address, the switch and the CA.
    async fn start() -> (SocketAddr, watch::Sender<bool>, Vec<u8>) {
        let ca = tls::load_or_create_ca(&temp_dir(), "PC").unwrap();
        let der = ca.cert_der().to_vec();
        let cache = CertCache::new(ca, Box::new(Vec::new)).unwrap();
        let (https, rx) = watch::channel(true);
        let certs = Arc::new(Mutex::new(Some(Arc::new(cache))));
        let listener = TapListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)), rx, certs).await.unwrap();
        let addr = listener.local_addr().unwrap().addr;
        let app = Router::new().route(
            "/",
            get(|ConnectInfo(peer): ConnectInfo<Peer>| async move { if peer.tls { "tls" } else { "plain" } }),
        );
        tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<Peer>()).await });
        (addr, https, der)
    }

    const GET: &[u8] = b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";

    async fn plain_get(addr: SocketAddr) -> String {
        let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        tcp.write_all(GET).await.unwrap();
        let mut out = String::new();
        tcp.read_to_string(&mut out).await.unwrap();
        out
    }

    async fn tls_get(addr: SocketAddr, ca: &[u8]) -> std::io::Result<String> {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(rustls::pki_types::CertificateDer::from(ca.to_vec())).unwrap();
        let client = rustls::ClientConfig::builder_with_provider(tls::provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(client));
        let name = rustls::pki_types::ServerName::IpAddress(std::net::IpAddr::from([127, 0, 0, 1]).into());
        let tcp = tokio::net::TcpStream::connect(addr).await?;
        let mut tls = connector.connect(name, tcp).await?;
        tls.write_all(GET).await?;
        let mut out = String::new();
        // A peer closing without close_notify is fine here; the body is already in.
        let _ = tls.read_to_string(&mut out).await;
        Ok(out)
    }

    #[tokio::test]
    async fn listener_sniffs_tls_and_plain_on_one_port() {
        let (addr, https, ca) = start().await;
        let plain = plain_get(addr).await;
        assert!(plain.starts_with("HTTP/1.1 200") && plain.ends_with("plain"), "{plain}");
        let secure = tls_get(addr, &ca).await.unwrap();
        assert!(secure.starts_with("HTTP/1.1 200") && secure.ends_with("tls"), "{secure}");
        // Off: a TLS connection is closed, plain HTTP still works.
        https.send_replace(false);
        assert!(tls_get(addr, &ca).await.is_err());
        assert!(plain_get(addr).await.ends_with("plain"));
    }

    #[tokio::test]
    async fn tls_closed_while_https_on_without_certificate() {
        // Any CA will do: the handshake must fail before a certificate is checked.
        let ca = tls::load_or_create_ca(&temp_dir(), "PC").unwrap().cert_der().to_vec();
        let (_https, rx) = watch::channel(true);
        let listener = TapListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)), rx, Certs::default()).await.unwrap();
        let addr = listener.local_addr().unwrap().addr;
        let app = Router::new().route("/", get(|| async { "plain" }));
        tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<Peer>()).await });
        assert!(tls_get(addr, &ca).await.is_err());
        assert!(plain_get(addr).await.ends_with("plain"));
    }

    #[tokio::test]
    async fn slow_client_does_not_block_accept() {
        let (addr, _https, ca) = start().await;
        // One socket that sends nothing, one stuck after the first byte of a ClientHello.
        let _idle = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut stuck = tokio::net::TcpStream::connect(addr).await.unwrap();
        stuck.write_all(&[0x16]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let started = Instant::now();
        assert!(plain_get(addr).await.ends_with("plain"));
        assert!(tls_get(addr, &ca).await.unwrap().ends_with("tls"));
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
    }
}
