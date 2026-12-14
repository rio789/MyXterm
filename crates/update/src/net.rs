//! The update checker's one HTTPS client (feature `checker`; Flatpak builds don't have it).
//!
//! Deliberately small and blocking (it runs on a worker thread the app starts only for a check or a download):
//! HTTP/1.1 `GET` over rustls with the OS trust store (normal validation, no pinning: corporate TLS inspection keeps
//! working; the signature is the root of trust), the system proxy through HTTP `CONNECT`, and:
//! - HTTPS only; the first URL never has a query string (redirect targets chosen by the server may);
//! - redirects only to the allow-list, at most 3 hops;
//! - the request carries `Host`, a generic `User-Agent`, `Accept`, `Accept-Encoding: identity`, `Connection: close`
//!   (and `Range` when resuming) — no cookies, `Referer`, `Accept-Language` or anything identifying;
//! - every response is size-capped and the whole metadata request is bounded by a 10 s deadline.
//!
//! Every call needs a [`Permit`]: the schedule decides, never this module.

use crate::download::{self, FileError};
use crate::metadata::Target;
use crate::proxy::{self, Proxy};
use crate::schedule::Permit;
use crate::url::{self, HttpsUrl};
use rustls::pki_types::ServerName;
use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// The whole metadata request (DNS, connect, TLS, redirects, body).
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// A download may take long; no single read may stall longer than this.
pub const DOWNLOAD_IDLE: Duration = Duration::from_secs(30);
/// Generic: no version, OS or anything else that tells one client from another.
pub const USER_AGENT: &str = "JettyTerm-Update";
pub const MAX_REDIRECTS: usize = 3;
const HEAD_MAX: usize = 16 * 1024;
const HEADERS_MAX: usize = 64;

/// Resolves host names (the test resolver maps them to a local server).
pub trait Resolver: Send + Sync {
    fn resolve(&self, host: &str, port: u16, timeout: Duration)
    -> std::io::Result<Vec<SocketAddr>>;
}

/// The OS resolver, bounded by `timeout` (resolution runs on a helper thread).
pub struct SystemResolver;

impl Resolver for SystemResolver {
    fn resolve(
        &self,
        host: &str,
        port: u16,
        timeout: Duration,
    ) -> std::io::Result<Vec<SocketAddr>> {
        let (tx, rx) = std::sync::mpsc::channel();
        let name = (host.to_string(), port);
        std::thread::Builder::new()
            .name("jettyterm-update-dns".into())
            .spawn(move || {
                let _ = tx.send(name.to_socket_addrs().map(|a| a.collect::<Vec<_>>()));
            })?;
        rx.recv_timeout(timeout)
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "DNS timed out"))?
    }
}

/// Which proxy to use.
#[derive(Debug, Clone)]
pub enum ProxyMode {
    /// [`proxy::system`] for each host.
    System,
    Direct,
    Fixed(Proxy),
    /// A fixed answer, as the system lookup would give it (tests).
    Choice(proxy::ProxyChoice),
}

/// Client configuration (tests swap the trust store, the resolver and the proxy).
#[derive(Clone)]
pub struct Config {
    pub tls: Arc<rustls::ClientConfig>,
    pub resolver: Arc<dyn Resolver>,
    pub proxy: ProxyMode,
    pub timeout: Duration,
    pub idle: Duration,
    /// Every TCP connect attempt made through this client.
    pub connects: Arc<AtomicUsize>,
}

/// Network failures, worded for the Updates page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    Url(String),
    /// A host outside the allow-list (redirect or URL).
    NotAllowed(String),
    TooManyRedirects,
    NotFound,
    /// HTTP 429 or GitHub's rate-limit 403: "try later", silently.
    RateLimited,
    /// The proxy wants credentials; background checks never prompt.
    ProxyAuth,
    /// A proxy is configured that this client can't use; nothing was sent (never a direct connection instead).
    ProxyUnsupported(String),
    Status(u16),
    TooLarge,
    Timeout,
    Tls(String),
    Io(String),
    BadResponse(String),
    Cancelled,
    File(FileError),
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetError::Url(e) => write!(f, "bad address: {e}"),
            NetError::NotAllowed(h) => {
                write!(f, "refused a redirect to {h} (not an allowed update host)")
            }
            NetError::TooManyRedirects => write!(f, "too many redirects"),
            NetError::NotFound => write!(f, "no update information there (not found)"),
            NetError::RateLimited => write!(
                f,
                "the server limits requests from this network address for now; try again later"
            ),
            NetError::ProxyAuth => {
                write!(f, "the proxy needs a sign-in (not done for update checks)")
            }
            NetError::ProxyUnsupported(what) => write!(
                f,
                "{what} is not supported for update checks; nothing was sent (set HTTPS_PROXY to an http:// proxy, or use a mirror)"
            ),
            NetError::Status(s) => write!(f, "unexpected response (HTTP {s})"),
            NetError::TooLarge => write!(f, "the response is larger than allowed"),
            NetError::Timeout => write!(f, "no answer in time"),
            NetError::Tls(e) => write!(f, "secure connection failed: {e}"),
            NetError::Io(e) => write!(f, "network error: {e}"),
            NetError::BadResponse(e) => write!(f, "unexpected response: {e}"),
            NetError::Cancelled => write!(f, "cancelled"),
            NetError::File(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for NetError {}

fn io_err(e: std::io::Error) -> NetError {
    match e.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => NetError::Timeout,
        _ => match e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>()) {
            Some(t) => NetError::Tls(t.to_string()),
            None => NetError::Io(e.to_string()),
        },
    }
}

/// The TLS configuration with the OS trust store, on the aws-lc-rs provider.
pub fn platform_tls() -> Result<Arc<rustls::ClientConfig>, NetError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = rustls_platform_verifier::Verifier::new(provider.clone())
        .map_err(|e| NetError::Tls(e.to_string()))?;
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|e| NetError::Tls(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// A response head.
struct Head {
    status: u16,
    headers: Vec<(String, String)>,
}

impl Head {
    fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

type Stream = rustls::StreamOwned<rustls::ClientConnection, TcpStream>;

pub struct Client {
    cfg: Config,
}

/// What one request should do with its body.
enum Sink<'a> {
    Memory {
        max: usize,
        out: &'a mut Vec<u8>,
    },
    File {
        part: &'a Path,
        offset: u64,
        total: u64,
        progress: &'a mut dyn FnMut(u64),
        cancel: &'a AtomicBool,
    },
}

impl Client {
    /// The production client: OS trust store, OS resolver, system proxy, 10 s.
    pub fn system() -> Result<Client, NetError> {
        Ok(Client::new(Config {
            tls: platform_tls()?,
            resolver: Arc::new(SystemResolver),
            proxy: ProxyMode::System,
            timeout: TIMEOUT,
            idle: DOWNLOAD_IDLE,
            connects: Arc::new(AtomicUsize::new(0)),
        }))
    }

    pub fn new(cfg: Config) -> Client {
        Client { cfg }
    }

    /// TCP connect attempts so far.
    pub fn connects(&self) -> usize {
        self.cfg.connects.load(Ordering::SeqCst)
    }

    /// `GET url` into memory, at most `max` bytes. `allow`: hosts the URL and every redirect must be on.
    pub fn get(
        &self,
        _permit: &Permit,
        url: &HttpsUrl,
        allow: &[String],
        max: usize,
    ) -> Result<Vec<u8>, NetError> {
        let mut out = Vec::new();
        let deadline = Instant::now() + self.cfg.timeout;
        self.fetch(
            url,
            allow,
            Some(deadline),
            &mut Sink::Memory { max, out: &mut out },
        )?;
        Ok(out)
    }

    /// Downloads `target` (resuming `<dir>/<name>.part`) and verifies its size and SHA-256. Returns the final path.
    #[allow(clippy::too_many_arguments)]
    pub fn download(
        &self,
        _permit: &Permit,
        url: &HttpsUrl,
        allow: &[String],
        target: &Target,
        dir: &Path,
        progress: &mut dyn FnMut(u64),
        cancel: &AtomicBool,
    ) -> Result<std::path::PathBuf, NetError> {
        let name = url
            .file_name()
            .filter(|n| !n.starts_with('.'))
            .ok_or_else(|| NetError::Url("no file name".into()))?;
        std::fs::create_dir_all(dir).map_err(io_err)?;
        let (part, done) = download::paths(dir, name);
        if done.exists() && download::verify_file(&done, target).is_ok() {
            return Ok(done);
        }
        let offset = download::resume_offset(&part, target);
        self.fetch(
            url,
            allow,
            Some(Instant::now() + download_budget(target.size)),
            &mut Sink::File {
                part: &part,
                offset,
                total: target.size,
                progress,
                cancel,
            },
        )?;
        std::fs::rename(&part, &done).map_err(io_err)?;
        download::verify_file(&done, target).map_err(NetError::File)?;
        Ok(done)
    }

    fn fetch(
        &self,
        first: &HttpsUrl,
        allow: &[String],
        deadline: Option<Instant>,
        sink: &mut Sink,
    ) -> Result<(), NetError> {
        if first.has_query() {
            return Err(NetError::Url(
                "update requests never carry a query string".into(),
            ));
        }
        let mut url = first.clone();
        for _hop in 0..=MAX_REDIRECTS {
            if !url::host_allowed(url.host(), allow) {
                return Err(NetError::NotAllowed(url.host().to_string()));
            }
            let range = match sink {
                Sink::File { offset, .. } if *offset > 0 => Some(*offset),
                _ => None,
            };
            let mut reader = self.request(&url, range, deadline)?;
            let head = read_head(&mut reader, &self.cfg, deadline)?;
            match head.status {
                301 | 302 | 303 | 307 | 308 => {
                    let loc = head
                        .get("location")
                        .ok_or_else(|| NetError::BadResponse("redirect without Location".into()))?;
                    url = url.join(loc).map_err(NetError::Url)?;
                    continue;
                }
                200 | 206 => return read_body(reader, &head, &self.cfg, deadline, sink),
                404 | 410 => return Err(NetError::NotFound),
                429 => return Err(NetError::RateLimited),
                403 if head.get("x-ratelimit-remaining") == Some("0") => {
                    return Err(NetError::RateLimited);
                }
                407 => return Err(NetError::ProxyAuth),
                s => return Err(NetError::Status(s)),
            }
        }
        Err(NetError::TooManyRedirects)
    }

    fn remaining(&self, deadline: Option<Instant>) -> Result<Duration, NetError> {
        remaining_until(deadline, self.cfg.idle)
    }

    fn connect(
        &self,
        host: &str,
        port: u16,
        deadline: Option<Instant>,
    ) -> Result<TcpStream, NetError> {
        let addrs = match host.parse::<std::net::IpAddr>() {
            Ok(ip) => vec![SocketAddr::new(ip, port)],
            Err(_) => self
                .cfg
                .resolver
                .resolve(host, port, self.remaining(deadline)?)
                .map_err(io_err)?,
        };
        let mut last = NetError::Io(format!("{host} has no address"));
        for a in addrs {
            self.cfg.connects.fetch_add(1, Ordering::SeqCst);
            match TcpStream::connect_timeout(&a, self.remaining(deadline)?) {
                Ok(s) => {
                    let _ = s.set_nodelay(true);
                    return Ok(s);
                }
                Err(e) => last = io_err(e),
            }
        }
        Err(last)
    }

    fn request(
        &self,
        url: &HttpsUrl,
        range: Option<u64>,
        deadline: Option<Instant>,
    ) -> Result<BufReader<Stream>, NetError> {
        let choice = match &self.cfg.proxy {
            ProxyMode::Direct => proxy::ProxyChoice::Direct,
            ProxyMode::Fixed(p) => proxy::ProxyChoice::Http(p.clone()),
            ProxyMode::Choice(c) => c.clone(),
            ProxyMode::System => proxy::system(url.host()),
        };
        let proxy = match choice {
            proxy::ProxyChoice::Direct => None,
            proxy::ProxyChoice::Http(p) => Some(p),
            proxy::ProxyChoice::Unsupported(what) => return Err(NetError::ProxyUnsupported(what)),
        };
        let mut tcp = match &proxy {
            Some(p) => self.connect(&p.host, p.port, deadline)?,
            None => self.connect(url.host(), url.port(), deadline)?,
        };
        set_timeouts(&tcp, self.remaining(deadline)?)?;
        if proxy.is_some() {
            tunnel(&mut tcp, url, &self.cfg, deadline)?;
        }
        let name = ServerName::try_from(url.host().to_string())
            .map_err(|_| NetError::Url("invalid server name".into()))?;
        let conn = rustls::ClientConnection::new(self.cfg.tls.clone(), name)
            .map_err(|e| NetError::Tls(e.to_string()))?;
        let mut stream = rustls::StreamOwned::new(conn, tcp);
        let mut req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {USER_AGENT}\r\nAccept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n",
            url.target(),
            url.host_header()
        );
        if let Some(r) = range {
            req.push_str(&format!("Range: bytes={r}-\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).map_err(io_err)?;
        stream.flush().map_err(io_err)?;
        Ok(BufReader::with_capacity(16 * 1024, stream))
    }
}

fn set_timeouts(tcp: &TcpStream, t: Duration) -> Result<(), NetError> {
    tcp.set_read_timeout(Some(t)).map_err(io_err)?;
    tcp.set_write_timeout(Some(t)).map_err(io_err)
}

/// HTTP CONNECT through the proxy.
fn tunnel(
    tcp: &mut TcpStream,
    url: &HttpsUrl,
    cfg: &Config,
    deadline: Option<Instant>,
) -> Result<(), NetError> {
    let target = if url.host().contains(':') {
        format!("[{}]:{}", url.host(), url.port())
    } else {
        format!("{}:{}", url.host(), url.port())
    };
    let req =
        format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nUser-Agent: {USER_AGENT}\r\n\r\n");
    tcp.write_all(req.as_bytes()).map_err(io_err)?;
    let mut r = BufReader::new(&mut *tcp);
    let head = read_head(&mut r, cfg, deadline)?;
    if !r.buffer().is_empty() {
        return Err(NetError::BadResponse(
            "proxy sent data before the tunnel".into(),
        ));
    }
    match head.status {
        200 => Ok(()),
        407 => Err(NetError::ProxyAuth),
        s => Err(NetError::BadResponse(format!(
            "proxy refused the connection (HTTP {s})"
        ))),
    }
}

fn read_line_bounded<R: BufRead>(r: &mut R, budget: &mut usize) -> Result<String, NetError> {
    let mut line = Vec::new();
    loop {
        let buf = r.fill_buf().map_err(io_err)?;
        if buf.is_empty() {
            return Err(NetError::BadResponse("connection closed early".into()));
        }
        let (take, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (i + 1, true),
            None => (buf.len(), false),
        };
        if take > *budget {
            return Err(NetError::BadResponse("response header too large".into()));
        }
        *budget -= take;
        line.extend_from_slice(&buf[..take]);
        r.consume(take);
        if done {
            break;
        }
    }
    while line.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
        line.pop();
    }
    String::from_utf8(line).map_err(|_| NetError::BadResponse("non-UTF-8 header".into()))
}

fn read_head<R: BufRead>(
    r: &mut R,
    _cfg: &Config,
    _deadline: Option<Instant>,
) -> Result<Head, NetError> {
    let mut budget = HEAD_MAX;
    let status_line = read_line_bounded(r, &mut budget)?;
    let mut parts = status_line.splitn(3, ' ');
    let (proto, code) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if !proto.starts_with("HTTP/1.") || code.len() != 3 {
        return Err(NetError::BadResponse("not an HTTP response".into()));
    }
    let status = code
        .parse::<u16>()
        .map_err(|_| NetError::BadResponse("bad status".into()))?;
    let mut headers = Vec::new();
    loop {
        let line = read_line_bounded(r, &mut budget)?;
        if line.is_empty() {
            break;
        }
        if headers.len() >= HEADERS_MAX {
            return Err(NetError::BadResponse("too many headers".into()));
        }
        let (k, v) = line
            .split_once(':')
            .ok_or_else(|| NetError::BadResponse("malformed header".into()))?;
        headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
    }
    Ok(Head { status, headers })
}

/// Time left before `deadline`, never more than `idle` per wait.
fn remaining_until(deadline: Option<Instant>, idle: Duration) -> Result<Duration, NetError> {
    match deadline {
        None => Ok(idle),
        Some(d) => d
            .checked_duration_since(Instant::now())
            .filter(|r| !r.is_zero())
            .map(|r| r.min(idle))
            .ok_or(NetError::Timeout),
    }
}

/// A whole download may take 2 minutes plus 1 s per 32 KiB (a slow drip can't hold a download open forever).
pub fn download_budget(size: u64) -> Duration {
    Duration::from_secs(120 + size / (32 * 1024))
}

/// Opens the `.part` file: never through a symlink, owner-only on Unix.
fn open_part(part: &Path, append: bool) -> std::io::Result<std::fs::File> {
    if std::fs::symlink_metadata(part).is_ok_and(|m| !m.is_file()) {
        std::fs::remove_file(part)?;
    }
    let mut o = std::fs::OpenOptions::new();
    o.create(true).write(true).append(append).truncate(!append);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    o.open(part)
}

fn read_body(
    mut r: BufReader<Stream>,
    head: &Head,
    cfg: &Config,
    deadline: Option<Instant>,
    sink: &mut Sink,
) -> Result<(), NetError> {
    let remaining = |deadline: Option<Instant>| remaining_until(deadline, cfg.idle);
    let chunked = head
        .get("transfer-encoding")
        .is_some_and(|t| t.to_ascii_lowercase().contains("chunked"));
    let length = head.get("content-length").map(|l| l.parse::<u64>());
    let length = match length {
        Some(Ok(n)) => Some(n),
        Some(Err(_)) => return Err(NetError::BadResponse("bad Content-Length".into())),
        None => None,
    };
    // Where the body goes, and its cap.
    let (cap, mut file, mut written) = match sink {
        Sink::Memory { max, .. } => (*max as u64, None, 0u64),
        Sink::File {
            part,
            offset,
            total,
            ..
        } => {
            let resumed = head.status == 206;
            if resumed {
                let ok = head
                    .get("content-range")
                    .is_some_and(|c| download::content_range_ok(c, *offset, *total));
                if !ok {
                    return Err(NetError::BadResponse(
                        "the server resumed at the wrong place".into(),
                    ));
                }
            }
            let start = if resumed { *offset } else { 0 };
            let f = open_part(part, resumed).map_err(io_err)?;
            (*total - start, Some(f), start)
        }
    };
    if length.is_some_and(|n| n > cap) {
        return Err(NetError::TooLarge);
    }
    let mut take = |data: &[u8], sink: &mut Sink, written: &mut u64| -> Result<(), NetError> {
        match sink {
            Sink::Memory { max, out } => {
                if out.len() + data.len() > *max {
                    return Err(NetError::TooLarge);
                }
                out.extend_from_slice(data);
            }
            Sink::File {
                total,
                progress,
                cancel,
                ..
            } => {
                if cancel.load(Ordering::Relaxed) {
                    return Err(NetError::Cancelled);
                }
                if *written + data.len() as u64 > *total {
                    return Err(NetError::TooLarge);
                }
                if let Some(f) = file.as_mut() {
                    f.write_all(data).map_err(io_err)?;
                }
                *written += data.len() as u64;
                progress(*written);
            }
        }
        Ok(())
    };
    let mut buf = vec![0u8; 32 * 1024];
    if chunked {
        let mut budget = 64 * 1024;
        loop {
            r.get_ref()
                .sock
                .set_read_timeout(Some(remaining(deadline)?))
                .map_err(io_err)?;
            let line = read_line_bounded(&mut r, &mut budget)?;
            let size = u64::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| NetError::BadResponse("bad chunk size".into()))?;
            if size == 0 {
                break;
            }
            let mut left = size;
            while left > 0 {
                r.get_ref()
                    .sock
                    .set_read_timeout(Some(remaining(deadline)?))
                    .map_err(io_err)?;
                let n = (left.min(buf.len() as u64)) as usize;
                r.read_exact(&mut buf[..n]).map_err(io_err)?;
                take(&buf[..n], sink, &mut written)?;
                left -= n as u64;
            }
            let crlf = read_line_bounded(&mut r, &mut budget)?;
            if !crlf.is_empty() {
                return Err(NetError::BadResponse("bad chunk end".into()));
            }
        }
    } else if let Some(mut left) = length {
        while left > 0 {
            r.get_ref()
                .sock
                .set_read_timeout(Some(remaining(deadline)?))
                .map_err(io_err)?;
            let n = (left.min(buf.len() as u64)) as usize;
            let got = r.read(&mut buf[..n]).map_err(io_err)?;
            if got == 0 {
                return Err(NetError::BadResponse(
                    "the connection closed before the end".into(),
                ));
            }
            take(&buf[..got], sink, &mut written)?;
            left -= got as u64;
        }
    } else {
        loop {
            r.get_ref()
                .sock
                .set_read_timeout(Some(remaining(deadline)?))
                .map_err(io_err)?;
            match r.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => take(&buf[..n], sink, &mut written)?,
                // A server that closes without TLS close_notify: the signature / hash catches a truncation.
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(io_err(e)),
            }
        }
    }
    if let Some(f) = file.as_mut() {
        f.sync_all().map_err(io_err)?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testserver::{Reply, Server};

    fn client(server: &Server, proxy: ProxyMode, timeout: Duration) -> Client {
        Client::new(Config {
            tls: server.client_tls(),
            resolver: server.resolver(),
            proxy,
            timeout,
            idle: Duration::from_secs(2),
            connects: Arc::new(AtomicUsize::new(0)),
        })
    }

    fn allow(hosts: &[&str]) -> Vec<String> {
        hosts.iter().map(|h| h.to_string()).collect()
    }

    fn u(s: &str) -> HttpsUrl {
        HttpsUrl::parse(s).expect("url")
    }

    #[test]
    fn the_request_carries_nothing_identifying() {
        let s = Server::start(|_| Reply::ok(b"{}".to_vec()));
        let c = client(&s, ProxyMode::Direct, TIMEOUT);
        let body = c
            .get(
                &Permit::test(),
                &u("https://github.com/a/latest.json"),
                &allow(&["github.com"]),
                1024,
            )
            .expect("get");
        assert_eq!(body, b"{}");
        let req = s.requests().pop().expect("one request");
        let lower = req.to_ascii_lowercase();
        assert!(req.starts_with("GET /a/latest.json HTTP/1.1\r\n"), "{req}");
        assert!(lower.contains("user-agent: jettyterm-update\r\n"), "{req}");
        for banned in [
            "cookie",
            "referer",
            "accept-language",
            "authorization",
            "x-",
        ] {
            assert!(!lower.contains(&format!("\n{banned}")), "{banned} in {req}");
        }
        assert!(!req.contains('?'));
        // A query string is refused before any connection.
        let before = c.connects();
        assert!(matches!(
            c.get(
                &Permit::test(),
                &u("https://github.com/a?id=1"),
                &allow(&["github.com"]),
                1024
            ),
            Err(NetError::Url(_))
        ));
        assert_eq!(c.connects(), before);
    }

    #[test]
    fn metadata_over_the_cap_is_rejected() {
        let s = Server::start(|_| Reply::ok(vec![b'x'; 70 * 1024]));
        let c = client(&s, ProxyMode::Direct, TIMEOUT);
        assert_eq!(
            c.get(
                &Permit::test(),
                &u("https://github.com/x"),
                &allow(&["github.com"]),
                crate::METADATA_MAX
            ),
            Err(NetError::TooLarge)
        );
        let chunked = Server::start(|_| Reply::chunked(vec![b'x'; 70 * 1024]));
        let c = client(&chunked, ProxyMode::Direct, TIMEOUT);
        assert_eq!(
            c.get(
                &Permit::test(),
                &u("https://github.com/x"),
                &allow(&["github.com"]),
                crate::METADATA_MAX
            ),
            Err(NetError::TooLarge)
        );
        let small = Server::start(|_| Reply::chunked(b"{\"a\":1}".to_vec()));
        let c = client(&small, ProxyMode::Direct, TIMEOUT);
        assert_eq!(
            c.get(
                &Permit::test(),
                &u("https://github.com/x"),
                &allow(&["github.com"]),
                1024
            )
            .expect("ok"),
            b"{\"a\":1}"
        );
    }

    #[test]
    fn redirects_follow_only_the_allow_list_and_at_most_three_hops() {
        let s = Server::start(|r| match r.path.as_str() {
            "/start" => {
                Reply::redirect("https://release-assets.githubusercontent.com/asset?sig=abc")
            }
            "/asset?sig=abc" => Reply::ok(b"payload".to_vec()),
            "/evil" => Reply::redirect("https://evil.example/latest.json"),
            p if p.starts_with("/loop") => {
                let n: u32 = p[5..].parse().unwrap_or(0);
                Reply::redirect(&format!("/loop{}", n + 1))
            }
            _ => Reply::status(404),
        });
        let c = client(&s, ProxyMode::Direct, TIMEOUT);
        let gh = allow(&["github.com", "*.githubusercontent.com"]);
        assert_eq!(
            c.get(&Permit::test(), &u("https://github.com/start"), &gh, 1024)
                .expect("followed"),
            b"payload"
        );
        assert_eq!(
            c.get(&Permit::test(), &u("https://github.com/evil"), &gh, 1024),
            Err(NetError::NotAllowed("evil.example".into()))
        );
        assert!(
            s.requests().iter().all(|r| !r.contains("evil.example")),
            "the refused host is never contacted"
        );
        assert_eq!(
            c.get(&Permit::test(), &u("https://github.com/loop0"), &gh, 1024),
            Err(NetError::TooManyRedirects)
        );
        assert_eq!(
            c.get(&Permit::test(), &u("https://github.com/nothing"), &gh, 1024),
            Err(NetError::NotFound)
        );
    }

    #[test]
    fn a_silent_server_times_out_at_the_deadline() {
        assert_eq!(TIMEOUT, Duration::from_secs(10));
        let s = Server::start(|_| Reply::hang());
        let c = client(&s, ProxyMode::Direct, Duration::from_millis(400));
        let t0 = Instant::now();
        let r = c.get(
            &Permit::test(),
            &u("https://github.com/x"),
            &allow(&["github.com"]),
            1024,
        );
        assert_eq!(r, Err(NetError::Timeout));
        assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    }

    #[test]
    fn rate_limits_and_proxy_auth_are_recognised() {
        let s = Server::start(|r| match r.path.as_str() {
            "/429" => Reply::status(429),
            "/403" => Reply::status(403).header("X-RateLimit-Remaining", "0"),
            _ => Reply::status(500),
        });
        let c = client(&s, ProxyMode::Direct, TIMEOUT);
        let a = allow(&["github.com"]);
        assert_eq!(
            c.get(&Permit::test(), &u("https://github.com/429"), &a, 10),
            Err(NetError::RateLimited)
        );
        assert_eq!(
            c.get(&Permit::test(), &u("https://github.com/403"), &a, 10),
            Err(NetError::RateLimited)
        );
        assert_eq!(
            c.get(&Permit::test(), &u("https://github.com/x"), &a, 10),
            Err(NetError::Status(500))
        );
    }

    #[test]
    fn an_unsupported_proxy_fails_without_any_connection() {
        let s = Server::start(|_| Reply::ok(b"direct".to_vec()));
        let c = client(
            &s,
            ProxyMode::Choice(proxy::ProxyChoice::Unsupported("a SOCKS proxy".into())),
            TIMEOUT,
        );
        let r = c.get(
            &Permit::test(),
            &u("https://github.com/x"),
            &allow(&["github.com"]),
            1024,
        );
        assert!(matches!(r, Err(NetError::ProxyUnsupported(_))), "{r:?}");
        assert_eq!(c.connects(), 0);
        assert!(s.requests().is_empty());
    }

    #[test]
    fn requests_go_through_an_http_connect_proxy() {
        let s = Server::start(|_| Reply::ok(b"via proxy".to_vec()));
        let p = s.proxy(false);
        let c = client(&s, ProxyMode::Fixed(p.addr()), TIMEOUT);
        assert_eq!(
            c.get(
                &Permit::test(),
                &u("https://github.com/x"),
                &allow(&["github.com"]),
                64
            )
            .expect("ok"),
            b"via proxy"
        );
        assert_eq!(p.connects(), ["CONNECT github.com:443 HTTP/1.1"]);
        let auth = s.proxy(true);
        let c = client(&s, ProxyMode::Fixed(auth.addr()), TIMEOUT);
        assert_eq!(
            c.get(
                &Permit::test(),
                &u("https://github.com/x"),
                &allow(&["github.com"]),
                64
            ),
            Err(NetError::ProxyAuth)
        );
    }

    #[test]
    fn an_untrusted_certificate_is_refused() {
        let s = Server::start(|_| Reply::ok(b"x".to_vec()));
        let other = Server::start(|_| Reply::ok(b"x".to_vec()));
        // Trust store of a different test CA: normal validation must fail.
        let c = Client::new(Config {
            tls: other.client_tls(),
            resolver: s.resolver(),
            proxy: ProxyMode::Direct,
            timeout: TIMEOUT,
            idle: Duration::from_secs(2),
            connects: Arc::new(AtomicUsize::new(0)),
        });
        assert!(matches!(
            c.get(
                &Permit::test(),
                &u("https://github.com/x"),
                &allow(&["github.com"]),
                64
            ),
            Err(NetError::Tls(_)) | Err(NetError::Io(_))
        ));
    }

    /// Truncated download + resume: the first attempt dies half-way; the second resumes with Range and verifies.
    #[test]
    fn a_truncated_download_resumes_and_verifies() {
        use sha2::Digest;
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let target = Target {
            url: u("https://github.com/r/myxterm.zip"),
            sha256: sha2::Sha256::digest(&data).into(),
            size: data.len() as u64,
        };
        let served = data.clone();
        let attempts = Arc::new(AtomicUsize::new(0));
        let a2 = attempts.clone();
        let s = Server::start(move |r| {
            let n = a2.fetch_add(1, Ordering::SeqCst);
            match r.range {
                None if n == 0 => Reply::ok(served.clone()).truncate_at(80_000),
                None => Reply::ok(served.clone()),
                Some(start) => Reply::partial(&served, start),
            }
        });
        let c = client(&s, ProxyMode::Direct, TIMEOUT);
        let dir = tempfile::tempdir().expect("d");
        let a = allow(&["github.com"]);
        let never = AtomicBool::new(false);
        let first = c.download(
            &Permit::test(),
            &target.url,
            &a,
            &target,
            dir.path(),
            &mut |_| {},
            &never,
        );
        assert!(first.is_err(), "{first:?}");
        let part = dir.path().join("myxterm.zip.part");
        let partial = std::fs::metadata(&part).expect("partial kept").len();
        assert!(partial > 0 && partial < target.size, "{partial}");
        let mut seen = 0;
        let done = c
            .download(
                &Permit::test(),
                &target.url,
                &a,
                &target,
                dir.path(),
                &mut |n| seen = n,
                &never,
            )
            .expect("resumed");
        assert_eq!(seen, target.size);
        assert_eq!(std::fs::read(&done).expect("r"), data);
        let reqs = s.requests();
        assert!(
            reqs.last()
                .expect("r")
                .contains(&format!("Range: bytes={partial}-\r\n")),
            "{reqs:?}"
        );
        // Already downloaded and verified: no request at all.
        let n = s.requests().len();
        c.download(
            &Permit::test(),
            &target.url,
            &a,
            &target,
            dir.path(),
            &mut |_| {},
            &never,
        )
        .expect("cached");
        assert_eq!(s.requests().len(), n);
    }

    #[test]
    fn a_download_with_the_wrong_hash_is_deleted() {
        let s = Server::start(|_| Reply::ok(b"not the release".to_vec()));
        let c = client(&s, ProxyMode::Direct, TIMEOUT);
        let target = Target {
            url: u("https://github.com/r/a.zip"),
            sha256: [1; 32],
            size: 15,
        };
        let dir = tempfile::tempdir().expect("d");
        let r = c.download(
            &Permit::test(),
            &target.url,
            &allow(&["github.com"]),
            &target,
            dir.path(),
            &mut |_| {},
            &AtomicBool::new(false),
        );
        assert_eq!(r, Err(NetError::File(FileError::Hash)));
        assert!(!dir.path().join("a.zip").exists());
        // Cancel stops a download.
        let r = c.download(
            &Permit::test(),
            &target.url,
            &allow(&["github.com"]),
            &target,
            dir.path(),
            &mut |_| {},
            &AtomicBool::new(true),
        );
        assert_eq!(r, Err(NetError::Cancelled));
    }

    /// Minor 5: the partial download is never written through a planted link.
    #[cfg(unix)]
    #[test]
    fn the_part_file_never_follows_a_link() {
        let d = tempfile::tempdir().expect("d");
        let victim = d.path().join("victim");
        std::fs::write(&victim, "keep").expect("w");
        let part = d.path().join("x.zip.part");
        std::os::unix::fs::symlink(&victim, &part).expect("ln");
        let mut f = open_part(&part, false).expect("open");
        std::io::Write::write_all(&mut f, b"new").expect("w");
        assert_eq!(std::fs::read(&victim).expect("r"), b"keep");
        assert!(std::fs::symlink_metadata(&part).expect("m").is_file());
        assert!(download_budget(30_000_000) > Duration::from_secs(120));
    }
}
