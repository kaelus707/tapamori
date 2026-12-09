//! One port for plain HTTP and TLS: each connection's first byte decides (0x16 starts a TLS handshake).
use std::{
    io,
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    extract::{connect_info::Connected, ConnectInfo},
    http::Request,
    serve::{IncomingStream, Listener},
    Router,
};
use hyper::{body::Incoming, server::conn::http1, service::service_fn, service::Service as _};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream, ToSocketAddrs},
    sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore},
};
use tokio_rustls::server::TlsStream;

use crate::tls::CertCache;

/// The first byte and the TLS handshake must each come within this, or the connection is dropped.
const SNIFF_TIMEOUT: Duration = Duration::from_secs(10);
const TLS_HANDSHAKE: u8 = 0x16;
/// LAN connections: at most `total` are handled at once (more wait up to `queue` for a slot, then are closed), and
/// at most `per_ip` may be open from one address (more are closed at once). `exempt` addresses (this PC) skip both,
/// so a LAN flood never locks out the editor.
#[derive(Clone, Copy)]
struct Limits {
    total: usize,
    per_ip: usize,
    queue: Duration,
    exempt: fn(IpAddr) -> bool,
}

/// A request's headers must arrive within this (it also closes a keep-alive connection idle this long).
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const LIMITS: Limits = Limits { total: 256, per_ip: 16, queue: HEADER_TIMEOUT, exempt: |ip| ip.is_loopback() };

/// The router's connect info: who is connected, and whether over TLS.
#[derive(Clone, Copy, Debug)]
pub struct Peer {
    pub addr: SocketAddr,
    pub tls: bool,
}

/// The server certificate, present once HTTPS was turned on (shared with the editor's save).
pub type Certs = Arc<Mutex<Option<Arc<CertCache>>>>;

enum Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

/// A connection with its hold on the limits; an upgraded WebSocket keeps the IO, so it keeps the hold too.
pub struct TapIo {
    stream: Stream,
    _slot: Slot,
}

/// Frees the connection's place in `Limits` when dropped.
struct Slot {
    _permit: Option<OwnedSemaphorePermit>,
    ip: Option<(Arc<Mutex<HashMap<IpAddr, usize>>>, IpAddr)>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some((open, ip)) = &self.ip {
            let mut open = open.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(n) = open.get_mut(ip) {
                *n -= 1;
                if *n == 0 {
                    open.remove(ip);
                }
            }
        }
    }
}

/// Accepts on its own task; a connection reaches `accept` only once it is sniffed (and handshaked).
pub struct TapListener {
    ready: mpsc::Receiver<(TapIo, Peer)>,
    local: SocketAddr,
}

impl TapListener {
    /// Binds now (so the caller sees `AddrInUse`); must run inside the runtime.
    pub async fn bind(addr: impl ToSocketAddrs, https: watch::Receiver<bool>, certs: Certs) -> io::Result<Self> {
        Self::bind_with(addr, https, certs, LIMITS).await
    }

    async fn bind_with(addr: impl ToSocketAddrs, https: watch::Receiver<bool>, certs: Certs, limits: Limits) -> io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let local = listener.local_addr()?;
        let (tx, ready) = mpsc::channel(64);
        tokio::spawn(accept_loop(listener, tx, https, certs, limits));
        Ok(Self { ready, local })
    }
}

async fn accept_loop(listener: TcpListener, tx: mpsc::Sender<(TapIo, Peer)>, https: watch::Receiver<bool>, certs: Certs, limits: Limits) {
    let slots = Arc::new(Semaphore::new(limits.total));
    let open: Arc<Mutex<HashMap<IpAddr, usize>>> = Arc::default();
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
        let ip = addr.ip().to_canonical();
        let exempt = (limits.exempt)(ip);
        let ip = if exempt {
            None
        } else {
            let mut counts = open.lock().unwrap_or_else(|p| p.into_inner());
            let n = counts.entry(ip).or_default();
            if *n >= limits.per_ip {
                continue; // dropping `tcp` closes it
            }
            *n += 1;
            Some((Arc::clone(&open), ip))
        };
        let (tx, https, certs, slots) = (tx.clone(), https.clone(), certs.clone(), Arc::clone(&slots));
        tokio::spawn(async move {
            let mut slot = Slot { _permit: None, ip };
            if !exempt {
                // A queued connection that never gets a slot (or whose client left) must not keep its per-IP place.
                slot._permit = tokio::select! {
                    _ = tx.closed() => return,
                    permit = tokio::time::timeout(limits.queue, slots.acquire_owned()) => match permit {
                        Ok(permit) => Some(permit.expect("the semaphore is never closed")),
                        Err(_) => return, // dropping `tcp` closes it
                    },
                };
            }
            if let Some((stream, peer)) = sniff(tcp, addr, &https, &certs).await {
                let _ = tx.send((TapIo { stream, _slot: slot }, peer)).await;
            }
        });
    }
}

/// Plain HTTP passes as is; TLS is handshaked while `https` is on and a certificate exists, and dropped otherwise.
async fn sniff(tcp: TcpStream, addr: SocketAddr, https: &watch::Receiver<bool>, certs: &Certs) -> Option<(Stream, Peer)> {
    let mut first = [0u8; 1];
    let n = tokio::time::timeout(SNIFF_TIMEOUT, tcp.peek(&mut first)).await.ok()?.ok()?;
    if n == 0 {
        return None;
    }
    if first[0] != TLS_HANDSHAKE {
        return Some((Stream::Plain(tcp), Peer { addr, tls: false }));
    }
    if !*https.borrow() {
        return None;
    }
    let acceptor = certs.lock().unwrap_or_else(|p| p.into_inner()).as_ref()?.acceptor();
    let tls = tokio::time::timeout(SNIFF_TIMEOUT, acceptor.accept(tcp)).await.ok()?.ok()?;
    Some((Stream::Tls(Box::new(tls)), Peer { addr, tls: true }))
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

/// Serves `app` with every request carrying `ConnectInfo<Peer>`.
pub async fn serve(listener: TapListener, app: Router) -> io::Result<()> {
    serve_with(listener, app, HEADER_TIMEOUT).await
}

/// axum::serve has no timer, so hyper's header timeout never fired; the connection limits live in the accept task.
async fn serve_with(mut listener: TapListener, app: Router, header_timeout: Duration) -> io::Result<()> {
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new()).header_read_timeout(header_timeout);
    loop {
        // A failed accept never reaches here: the accept task skips it.
        let (io, peer) = listener.accept().await;
        let app = TowerToHyperService::new(app.clone());
        let service = service_fn(move |mut req: Request<Incoming>| {
            req.extensions_mut().insert(ConnectInfo(peer));
            app.call(req)
        });
        let conn = http.serve_connection(TokioIo::new(io), service).with_upgrades();
        tokio::spawn(async move {
            let _ = conn.await;
        });
    }
}

impl AsyncRead for TapIo {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        match &mut self.get_mut().stream {
            Stream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Stream::Tls(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for TapIo {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        match &mut self.get_mut().stream {
            Stream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Stream::Tls(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_write_vectored(self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[io::IoSlice<'_>]) -> Poll<io::Result<usize>> {
        match &mut self.get_mut().stream {
            Stream::Plain(s) => Pin::new(s).poll_write_vectored(cx, bufs),
            Stream::Tls(s) => Pin::new(s).poll_write_vectored(cx, bufs),
        }
    }

    fn is_write_vectored(&self) -> bool {
        match &self.stream {
            Stream::Plain(s) => s.is_write_vectored(),
            Stream::Tls(s) => s.is_write_vectored(),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.get_mut().stream {
            Stream::Plain(s) => Pin::new(s).poll_flush(cx),
            Stream::Tls(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.get_mut().stream {
            Stream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Stream::Tls(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tls::{self, CertCache};
    use axum::{
        extract::ws::WebSocketUpgrade,
        routing::get,
    };
    use futures_util::{SinkExt, StreamExt};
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

    /// Only 127.0.0.1 counts as this PC here, so `lan` clients (127.0.0.2) stand in for LAN devices.
    fn limits(total: usize, per_ip: usize) -> Limits {
        Limits { total, per_ip, queue: HEADER_TIMEOUT, exempt: |ip| ip == IpAddr::from([127, 0, 0, 1]) }
    }

    async fn lan(addr: SocketAddr) -> tokio::net::TcpStream {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind(SocketAddr::from(([127, 0, 0, 2], 0))).unwrap();
        socket.connect(addr).await.unwrap()
    }

    /// The limited server on plain HTTP: `/` answers `plain`, `/ws` echoes WebSocket messages.
    async fn start_capped(limits: Limits, header_timeout: Duration) -> SocketAddr {
        let (_https, rx) = watch::channel(false);
        let listener = TapListener::bind_with(SocketAddr::from(([127, 0, 0, 1], 0)), rx, Certs::default(), limits).await.unwrap();
        let addr = listener.local_addr().unwrap().addr;
        let app = Router::new()
            .route("/", get(|ConnectInfo(peer): ConnectInfo<Peer>| async move { if peer.tls { "tls" } else { "plain" } }))
            .route(
                "/ws",
                get(|ws: WebSocketUpgrade| async {
                    ws.on_upgrade(|mut socket| async move {
                        while let Some(Ok(msg)) = socket.recv().await {
                            if socket.send(msg).await.is_err() {
                                break;
                            }
                        }
                    })
                }),
            );
        tokio::spawn(serve_with(listener, app, header_timeout));
        addr
    }

    /// Sends a keep-alive GET and reads until its body is in; the socket stays open.
    async fn keep_alive_get(tcp: &mut tokio::net::TcpStream) {
        tcp.write_all(b"GET / HTTP/1.1
Host: 127.0.0.1

").await.unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 512];
        while !got.ends_with(b"plain") {
            let n = tokio::time::timeout(Duration::from_secs(3), tcp.read(&mut buf)).await.expect("no response in time").unwrap();
            assert!(n > 0, "closed early: {}", String::from_utf8_lossy(&got));
            got.extend_from_slice(&buf[..n]);
        }
        assert!(got.starts_with(b"HTTP/1.1 200"), "{}", String::from_utf8_lossy(&got));
    }

    /// True when the server sends nothing on `tcp` for a while.
    async fn stays_silent(tcp: &mut tokio::net::TcpStream) -> bool {
        let mut buf = [0u8; 64];
        tokio::time::timeout(Duration::from_millis(300), tcp.read(&mut buf)).await.is_err()
    }

    #[tokio::test]
    async fn slow_headers_are_dropped() {
        let addr = start_capped(LIMITS, Duration::from_millis(200)).await;
        let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        tcp.write_all(b"GET / HTTP/1.1
").await.unwrap();
        let mut rest = Vec::new();
        // Closed by the server (EOF or reset) well before the client would give up.
        let closed = tokio::time::timeout(Duration::from_secs(3), tcp.read_to_end(&mut rest)).await;
        assert!(closed.is_ok(), "the connection stayed open");
    }

    #[tokio::test]
    async fn connection_cap_holds_extra_connections() {
        let addr = start_capped(limits(2, 16), HEADER_TIMEOUT).await;
        let mut a = lan(addr).await;
        let mut b = lan(addr).await;
        keep_alive_get(&mut a).await;
        keep_alive_get(&mut b).await;
        let mut c = lan(addr).await;
        c.write_all(b"GET / HTTP/1.1
Host: 127.0.0.1

").await.unwrap();
        assert!(stays_silent(&mut c).await, "a third connection was served past the cap");
        drop(a);
        let mut got = Vec::new();
        let mut buf = [0u8; 512];
        while !got.ends_with(b"plain") {
            let n = tokio::time::timeout(Duration::from_secs(3), c.read(&mut buf)).await.expect("not served after a slot freed").unwrap();
            assert!(n > 0);
            got.extend_from_slice(&buf[..n]);
        }
        drop(b);
    }

    #[tokio::test]
    async fn a_connection_queued_too_long_is_closed_and_frees_its_place() {
        let addr = start_capped(Limits { queue: Duration::from_millis(200), ..limits(1, 2) }, HEADER_TIMEOUT).await;
        let mut a = lan(addr).await;
        keep_alive_get(&mut a).await;
        let mut queued = lan(addr).await;
        let mut buf = [0u8; 64];
        let read = tokio::time::timeout(Duration::from_secs(3), queued.read(&mut buf)).await.expect("the queued connection was kept open");
        assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
        // Its per-IP place is free again: the next one from the address is queued (closed after the wait), not
        // refused at once.
        let mut again = lan(addr).await;
        let start = std::time::Instant::now();
        let read = tokio::time::timeout(Duration::from_secs(3), again.read(&mut buf)).await.expect("the queued connection was kept open");
        assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
        assert!(start.elapsed() >= Duration::from_millis(150), "refused at once: the per-IP place leaked");
        drop(a);
    }

    #[tokio::test]
    async fn websocket_upgrade_works_and_holds_its_slot() {
        let addr = start_capped(limits(1, 16), HEADER_TIMEOUT).await;
        let (mut ws, _) = tokio_tungstenite::client_async(format!("ws://{addr}/ws"), lan(addr).await).await.unwrap();
        ws.send(tokio_tungstenite::tungstenite::Message::text("hi")).await.unwrap();
        let echo = tokio::time::timeout(Duration::from_secs(3), ws.next()).await.unwrap().unwrap().unwrap();
        assert_eq!(echo.into_text().unwrap().as_str(), "hi");
        // The upgraded socket still holds the only slot.
        let mut other = lan(addr).await;
        other.write_all(b"GET / HTTP/1.1
Host: 127.0.0.1

").await.unwrap();
        assert!(stays_silent(&mut other).await, "served while the WebSocket held the slot");
        drop(ws);
        let mut buf = [0u8; 512];
        let n = tokio::time::timeout(Duration::from_secs(3), other.read(&mut buf)).await.expect("not served after the WebSocket closed").unwrap();
        assert!(buf[..n].starts_with(b"HTTP/1.1 200"), "{}", String::from_utf8_lossy(&buf[..n]));
    }

    #[tokio::test]
    async fn one_address_is_limited_and_this_pc_is_exempt() {
        let addr = start_capped(limits(16, 16), HEADER_TIMEOUT).await;
        let mut held = Vec::new();
        for _ in 0..16 {
            let mut tcp = lan(addr).await;
            keep_alive_get(&mut tcp).await;
            held.push(tcp);
        }
        // The 17th from the same address is closed at once, not queued.
        let mut extra = lan(addr).await;
        let mut buf = [0u8; 64];
        let read = tokio::time::timeout(Duration::from_secs(1), extra.read(&mut buf)).await.expect("the 17th connection was kept open");
        assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
        // The global cap is used up too, yet this PC is still served.
        assert!(plain_get(addr).await.ends_with("plain"));
        // A freed place counts again.
        held.pop();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut again = lan(addr).await;
        keep_alive_get(&mut again).await;
    }
}
