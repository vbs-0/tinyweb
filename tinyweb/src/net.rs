//! A small HTTP/1.1 client behind a stream trait the embedder implements, so TLS (or no TLS) stays
//! outside the engine. It does keep-alive, chunked bodies, gzip and deflate, redirects with the
//! right method rules, and cookies with domain, path, expiry and `Secure` handling. Every
//! allocation driven by the network is size capped.

use crate::url;
use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    Connect,
    Io,
    Protocol(&'static str),
    TooLarge,
    TooManyRedirects,
}

pub trait Stream {
    /// Reads some bytes; `Ok(0)` means the peer closed the connection.
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, NetError>;
    fn write_all(&mut self, data: &[u8]) -> Result<(), NetError>;
}

pub trait Transport {
    fn connect(&mut self, secure: bool, host: &str, port: u16) -> Result<Box<dyn Stream>, NetError>;
}

/// A request as a host service sees it. Redirects, cookies and content decoding stay with the
/// [`Client`]; the host only moves bytes (and brings TLS).
pub struct WireRequest<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a [(String, String)],
    pub body: &'a [u8],
}

/// What the host sends back: the status, every header line (repeated names kept) and the body with
/// transfer framing removed but any `Content-Encoding` intact.
pub struct WireResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// An alternative to [`Transport`] for embedders whose platform offers whole HTTP exchanges.
pub trait Exchange {
    fn exchange(&mut self, request: &WireRequest) -> Result<WireResponse, NetError>;
}

pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn get(url: &str) -> Request {
        Request { method: "GET".to_string(), url: url.to_string(), headers: Vec::new(), body: Vec::new() }
    }
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The address after redirects.
    pub url: String,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// The body as text, decoded with the `Content-Type` charset.
    pub fn text(&self) -> String {
        crate::charset::decode(&self.body, self.header("content-type"))
    }
}

// ---- cookies -------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub host_only: bool,
    pub path: String,
    pub expires: Option<i64>,
    pub secure: bool,
    pub http_only: bool,
}

#[derive(Default)]
pub struct CookieJar {
    pub cookies: Vec<Cookie>,
}

const MAX_COOKIE: usize = 4096;
const MAX_COOKIES: usize = 3000;
const MAX_PER_DOMAIN: usize = 50;

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parses an HTTP date (`Sun, 06 Nov 1994 08:49:37 GMT` and the RFC 850 and asctime forms).
pub fn parse_http_date(text: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let (mut day, mut month, mut year, mut time) = (None, None, None, None);
    for token in text.split(|c: char| c == ' ' || c == ',' || c == '-').filter(|t| !t.is_empty()) {
        if token.contains(':') {
            let parts: Vec<i64> = token.split(':').filter_map(|p| p.parse().ok()).collect();
            if parts.len() == 3 {
                time = Some(parts[0] * 3600 + parts[1] * 60 + parts[2]);
            }
        } else if let Some(m) = MONTHS.iter().position(|m| token.len() >= 3 && token[..3].eq_ignore_ascii_case(m)) {
            month = Some(m as i64 + 1);
        } else if let Ok(n) = token.parse::<i64>() {
            if day.is_none() && n <= 31 && token.len() <= 2 {
                day = Some(n);
            } else if year.is_none() {
                year = Some(if token.len() <= 2 { n + if n < 70 { 2000 } else { 1900 } } else { n });
            }
        }
    }
    Some(days_from_civil(year?, month?, day?) * 86_400 + time?)
}

fn host_and_port(authority: &str, secure: bool) -> (String, u16) {
    let host_part = authority.rsplit('@').next().unwrap_or(authority);
    match host_part.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => (h.to_ascii_lowercase(), p.parse().unwrap_or(if secure { 443 } else { 80 })),
        _ => (host_part.to_ascii_lowercase(), if secure { 443 } else { 80 }),
    }
}

fn domain_matches(host: &str, domain: &str, host_only: bool) -> bool {
    host == domain || (!host_only && host.len() > domain.len() && host.ends_with(domain) && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
}

fn path_matches(request: &str, cookie: &str) -> bool {
    request == cookie || (request.starts_with(cookie) && (cookie.ends_with('/') || request.as_bytes().get(cookie.len()) == Some(&b'/')))
}

impl CookieJar {
    /// Stores one `Set-Cookie` header received for `request_url`.
    pub fn store(&mut self, request_url: &str, set_cookie: &str, now: i64) {
        if set_cookie.len() > MAX_COOKIE {
            return;
        }
        let Some((scheme, authority, path)) = url::split(request_url) else { return };
        let (host, _) = host_and_port(authority, scheme == "https");
        let mut parts = set_cookie.split(';');
        let Some((name, value)) = parts.next().and_then(|p| p.split_once('=')) else { return };
        let (name, value) = (name.trim().to_string(), value.trim().to_string());
        if name.is_empty() {
            return;
        }
        let default_path = match path.split('?').next().unwrap_or("/").rfind('/') {
            Some(0) | None => "/".to_string(),
            Some(at) => path[..at].to_string(),
        };
        let mut cookie = Cookie { name, value, domain: host.clone(), host_only: true, path: default_path, expires: None, secure: false, http_only: false };
        let mut delete = false;
        for attr in parts {
            let (key, val) = attr.split_once('=').map_or((attr.trim(), ""), |(k, v)| (k.trim(), v.trim()));
            match key.to_ascii_lowercase().as_str() {
                "domain" => {
                    let d = val.trim_start_matches('.').to_ascii_lowercase();
                    if d.contains('.') && domain_matches(&host, &d, false) {
                        cookie.domain = d;
                        cookie.host_only = false;
                    } else {
                        return;
                    }
                }
                "path" if val.starts_with('/') => cookie.path = val.to_string(),
                "max-age" => {
                    if let Ok(n) = val.parse::<i64>() {
                        cookie.expires = Some(now + n);
                        delete = n <= 0;
                    }
                }
                "expires" => {
                    if cookie.expires.is_none() {
                        if let Some(t) = parse_http_date(val) {
                            cookie.expires = Some(t);
                            delete = t <= now;
                        }
                    }
                }
                "secure" => cookie.secure = true,
                "httponly" => cookie.http_only = true,
                _ => {}
            }
        }
        self.cookies.retain(|c| !(c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path));
        if delete {
            return;
        }
        if self.cookies.iter().filter(|c| c.domain == cookie.domain).count() >= MAX_PER_DOMAIN {
            if let Some(oldest) = self.cookies.iter().position(|c| c.domain == cookie.domain) {
                self.cookies.remove(oldest);
            }
        }
        if self.cookies.len() >= MAX_COOKIES {
            self.cookies.remove(0);
        }
        self.cookies.push(cookie);
    }

    fn matching(&self, request_url: &str, now: i64) -> Vec<&Cookie> {
        let Some((scheme, authority, path)) = url::split(request_url) else { return Vec::new() };
        let (host, _) = host_and_port(authority, scheme == "https");
        let path = path.split('?').next().unwrap_or("/");
        let mut found: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|c| domain_matches(&host, &c.domain, c.host_only) && path_matches(path, &c.path) && (!c.secure || scheme == "https") && c.expires.is_none_or(|e| e > now))
            .collect();
        found.sort_by_key(|c| core::cmp::Reverse(c.path.len()));
        found
    }

    /// The `Cookie` request header for `request_url`.
    pub fn header(&self, request_url: &str, now: i64) -> Option<String> {
        let found = self.matching(request_url, now);
        (!found.is_empty()).then(|| found.iter().map(|c| alloc::format!("{}={}", c.name, c.value)).collect::<Vec<_>>().join("; "))
    }

    /// What `document.cookie` reads: the cookies scripts may see.
    pub fn document_cookie(&self, request_url: &str, now: i64) -> String {
        self.matching(request_url, now).iter().filter(|c| !c.http_only).map(|c| alloc::format!("{}={}", c.name, c.value)).collect::<Vec<_>>().join("; ")
    }
}

// ---- decoding --------------------------------------------------------------------------------

fn gunzip(data: &[u8], limit: usize) -> Result<Vec<u8>, NetError> {
    if data.len() < 18 || data[0] != 0x1f || data[1] != 0x8b || data[2] != 8 {
        return Err(NetError::Protocol("bad gzip header"));
    }
    let flags = data[3];
    let mut at = 10;
    if flags & 4 != 0 {
        let extra = u16::from_le_bytes([*data.get(at).ok_or(NetError::Protocol("gzip"))?, *data.get(at + 1).ok_or(NetError::Protocol("gzip"))?]) as usize;
        at += 2 + extra;
    }
    for bit in [8u8, 16] {
        if flags & bit != 0 {
            at += data.get(at..).and_then(|s| s.iter().position(|&b| b == 0)).ok_or(NetError::Protocol("gzip"))? + 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    let body = data.get(at..data.len() - 8).ok_or(NetError::Protocol("gzip"))?;
    miniz_oxide::inflate::decompress_to_vec_with_limit(body, limit).map_err(|_| NetError::TooLarge)
}

fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, NetError> {
    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(data, limit).or_else(|_| miniz_oxide::inflate::decompress_to_vec_with_limit(data, limit)).map_err(|_| NetError::Protocol("bad deflate"))
}

// ---- reading responses -------------------------------------------------------------------------

struct Reader<'a> {
    stream: &'a mut dyn Stream,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl Reader<'_> {
    fn fill(&mut self) -> Result<bool, NetError> {
        if self.eof {
            return Ok(false);
        }
        let mut chunk = [0u8; 8192];
        let n = self.stream.read(&mut chunk)?;
        if n == 0 {
            self.eof = true;
            return Ok(false);
        }
        self.buf.drain(..self.pos);
        self.pos = 0;
        self.buf.extend_from_slice(&chunk[..n]);
        Ok(true)
    }

    fn line(&mut self, max: usize) -> Result<Option<String>, NetError> {
        loop {
            if let Some(at) = self.buf[self.pos..].windows(2).position(|w| w == b"\r\n") {
                let line = String::from_utf8_lossy(&self.buf[self.pos..self.pos + at]).into_owned();
                self.pos += at + 2;
                return Ok(Some(line));
            }
            if self.buf.len() - self.pos > max {
                return Err(NetError::Protocol("header line too long"));
            }
            if !self.fill()? {
                return Ok(None);
            }
        }
    }

    fn take(&mut self, n: usize, out: &mut Vec<u8>) -> Result<(), NetError> {
        let mut left = n;
        while left > 0 {
            if self.pos == self.buf.len() && !self.fill()? {
                return Err(NetError::Protocol("body ended early"));
            }
            let k = left.min(self.buf.len() - self.pos);
            out.extend_from_slice(&self.buf[self.pos..self.pos + k]);
            self.pos += k;
            left -= k;
        }
        Ok(())
    }

    fn rest(&mut self, out: &mut Vec<u8>, limit: usize) -> Result<(), NetError> {
        loop {
            out.extend_from_slice(&self.buf[self.pos..]);
            self.pos = self.buf.len();
            if out.len() > limit {
                return Err(NetError::TooLarge);
            }
            if !self.fill()? {
                return Ok(());
            }
        }
    }
}

struct Idle {
    key: String,
    stream: Box<dyn Stream>,
}

pub struct Client {
    pub jar: CookieJar,
    pub user_agent: String,
    pub max_body: usize,
    pub max_redirects: u8,
    idle: Vec<Idle>,
}

impl Default for Client {
    fn default() -> Client {
        Client::new()
    }
}

impl Client {
    pub fn new() -> Client {
        Client { jar: CookieJar::default(), user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:121.0) Gecko/20100101 Firefox/121.0".to_string(), max_body: 64 * 1024 * 1024, max_redirects: 10, idle: Vec::new() }
    }

    /// Fetches the request, following redirects. `now` is the Unix time for cookie expiry.
    pub fn fetch(&mut self, transport: &mut dyn Transport, req: Request, now: i64) -> Result<Response, NetError> {
        self.follow(req, |client, req| client.once(transport, req, now))
    }

    /// Like [`Client::fetch`], over a host service that performs whole exchanges.
    pub fn fetch_via(&mut self, exchange: &mut dyn Exchange, req: Request, now: i64) -> Result<Response, NetError> {
        self.follow(req, |client, req| client.once_exchange(exchange, req, now))
    }

    fn follow(&mut self, mut req: Request, mut send: impl FnMut(&mut Client, &Request) -> Result<Response, NetError>) -> Result<Response, NetError> {
        for _ in 0..=self.max_redirects {
            let response = send(self, &req)?;
            let redirect = matches!(response.status, 301 | 302 | 303 | 307 | 308);
            let Some(location) = response.header("location").filter(|_| redirect).map(str::to_string) else {
                return Ok(response);
            };
            req.url = url::resolve(&req.url, &location);
            if matches!(response.status, 301 | 302 | 303) && req.method != "HEAD" {
                if req.method != "GET" {
                    req.method = "GET".to_string();
                }
                req.body.clear();
                req.headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type") && !k.eq_ignore_ascii_case("content-length"));
            }
        }
        Err(NetError::TooManyRedirects)
    }

    pub fn decode_body(&self, encoding: Option<&str>, body: Vec<u8>) -> Result<Vec<u8>, NetError> {
        match encoding.map(str::to_ascii_lowercase).as_deref() {
            Some("gzip") | Some("x-gzip") => gunzip(&body, self.max_body),
            Some("deflate") => inflate(&body, self.max_body),
            _ => Ok(body),
        }
    }

    fn once_exchange(&mut self, exchange: &mut dyn Exchange, req: &Request, now: i64) -> Result<Response, NetError> {
        let (scheme, _, _) = url::split(&req.url).ok_or(NetError::Protocol("bad url"))?;
        if scheme != "http" && scheme != "https" {
            return Err(NetError::Protocol("unsupported scheme"));
        }
        let headers = self.prepare_headers(req, now);
        let raw = exchange.exchange(&WireRequest { method: &req.method, url: &req.url, headers: &headers, body: &req.body })?;
        self.absorb_cookies(&req.url, &raw.headers, now);
        if raw.body.len() > self.max_body {
            return Err(NetError::TooLarge);
        }
        let encoding = raw.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-encoding")).map(|(_, v)| v.clone());
        let body = self.decode_body(encoding.as_deref(), raw.body)?;
        Ok(Response { status: raw.status, headers: raw.headers, body, url: req.url.clone() })
    }

    /// The headers a request would send, including cookies. Public so an embedder can start
    /// several requests at once (images) without duplicating the policy here.
    pub fn prepare_headers(&mut self, req: &Request, now: i64) -> Vec<(String, String)> {
        let mut headers: Vec<(String, String)> = alloc::vec![
            ("User-Agent".to_string(), self.user_agent.clone()),
            ("Accept".to_string(), "*/*".to_string()),
            ("Accept-Encoding".to_string(), "gzip, deflate".to_string()),
            ("Accept-Language".to_string(), "en-US,en;q=0.9".to_string()),
        ];
        if let Some(cookie) = self.jar.header(&req.url, now) {
            headers.push(("Cookie".to_string(), cookie));
        }
        for (k, v) in &req.headers {
            if k.eq_ignore_ascii_case("host") || k.eq_ignore_ascii_case("content-length") || k.eq_ignore_ascii_case("connection") {
                continue;
            }
            match headers.iter_mut().find(|(name, _)| name.eq_ignore_ascii_case(k)) {
                Some(existing) => existing.1 = v.clone(),
                None => headers.push((k.clone(), v.clone())),
            }
        }
        headers
    }

    /// Stores every `Set-Cookie` in a response.
    pub fn absorb_cookies(&mut self, url: &str, headers: &[(String, String)], now: i64) {
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("set-cookie") {
                self.jar.store(url, v, now);
            }
        }
    }

    fn once(&mut self, transport: &mut dyn Transport, req: &Request, now: i64) -> Result<Response, NetError> {
        let (scheme, authority, path) = url::split(&req.url).ok_or(NetError::Protocol("bad url"))?;
        let secure = scheme == "https";
        if !secure && scheme != "http" {
            return Err(NetError::Protocol("unsupported scheme"));
        }
        let (host, port) = host_and_port(authority, secure);
        let key = alloc::format!("{scheme}://{host}:{port}");
        let mut head = alloc::format!("{} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {}\r\nAccept: */*\r\nAccept-Encoding: gzip, deflate\r\nAccept-Language: en-US,en;q=0.9\r\nConnection: keep-alive\r\n", req.method, path, authority.rsplit('@').next().unwrap_or(authority), self.user_agent);
        if let Some(cookie) = self.jar.header(&req.url, now) {
            head.push_str(&alloc::format!("Cookie: {cookie}\r\n"));
        }
        for (k, v) in &req.headers {
            if !k.eq_ignore_ascii_case("host") && !k.eq_ignore_ascii_case("content-length") && !k.eq_ignore_ascii_case("connection") {
                head.push_str(&alloc::format!("{k}: {v}\r\n"));
            }
        }
        if !req.body.is_empty() || matches!(req.method.as_str(), "POST" | "PUT" | "PATCH") {
            head.push_str(&alloc::format!("Content-Length: {}\r\n", req.body.len()));
        }
        head.push_str("\r\n");
        let mut bytes = head.into_bytes();
        bytes.extend_from_slice(&req.body);
        // A reused connection may have been closed by the server: retry once on a fresh one.
        let mut attempt = 0;
        loop {
            let reused = self.idle.iter().position(|i| i.key == key).map(|at| self.idle.remove(at).stream);
            let was_reused = reused.is_some();
            let mut stream = match reused {
                Some(s) => s,
                None => transport.connect(secure, &host, port)?,
            };
            let result = stream.write_all(&bytes).and_then(|_| self.read_response(&mut stream, req, now));
            match result {
                Ok((response, keep)) => {
                    if keep {
                        self.idle.push(Idle { key, stream });
                        self.idle.truncate(6);
                    }
                    return Ok(response);
                }
                Err(_) if was_reused && attempt == 0 => attempt += 1,
                Err(e) => return Err(e),
            }
        }
    }

    fn read_response(&mut self, stream: &mut Box<dyn Stream>, req: &Request, now: i64) -> Result<(Response, bool), NetError> {
        let mut reader = Reader { stream: stream.as_mut(), buf: Vec::new(), pos: 0, eof: false };
        let (status, headers, http11) = loop {
            let status_line = reader.line(8192)?.ok_or(NetError::Protocol("no response"))?;
            let mut parts = status_line.split_whitespace();
            let version = parts.next().unwrap_or("");
            let status: u16 = parts.next().and_then(|s| s.parse().ok()).ok_or(NetError::Protocol("bad status line"))?;
            let mut headers: Vec<(String, String)> = Vec::new();
            let mut total = 0;
            loop {
                let line = reader.line(16 * 1024)?.ok_or(NetError::Protocol("headers ended early"))?;
                if line.is_empty() {
                    break;
                }
                total += line.len();
                if total > 128 * 1024 {
                    return Err(NetError::TooLarge);
                }
                if let Some((k, v)) = line.split_once(':') {
                    headers.push((k.trim().to_string(), v.trim().to_string()));
                }
            }
            if status == 100 || status == 102 {
                continue;
            }
            break (status, headers, version.ends_with("1.1"));
        };
        let header = |name: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str());
        for (k, v) in &headers {
            if k.eq_ignore_ascii_case("set-cookie") {
                self.jar.store(&req.url, v, now);
            }
        }
        let mut body = Vec::new();
        let chunked = header("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
        let length = header("content-length").and_then(|v| v.parse::<usize>().ok());
        let no_body = req.method == "HEAD" || status == 204 || status == 304 || (100..200).contains(&status);
        let mut delimited = true;
        if no_body {
        } else if chunked {
            loop {
                let size_line = reader.line(64)?.ok_or(NetError::Protocol("chunk size"))?;
                let size = usize::from_str_radix(size_line.split(';').next().unwrap_or("").trim(), 16).map_err(|_| NetError::Protocol("bad chunk size"))?;
                if size == 0 {
                    while reader.line(16 * 1024)?.is_some_and(|l| !l.is_empty()) {}
                    break;
                }
                if body.len() + size > self.max_body {
                    return Err(NetError::TooLarge);
                }
                reader.take(size, &mut body)?;
                reader.line(8)?;
            }
        } else if let Some(n) = length {
            if n > self.max_body {
                return Err(NetError::TooLarge);
            }
            reader.take(n, &mut body)?;
        } else {
            delimited = false;
            reader.rest(&mut body, self.max_body)?;
        }
        let keep = delimited && http11 && !reader.eof && !header("connection").is_some_and(|v| v.eq_ignore_ascii_case("close"));
        let encoding = header("content-encoding").map(str::to_string);
        let body = self.decode_body(encoding.as_deref(), body)?;
        Ok((Response { status, headers, body, url: req.url.clone() }, keep))
    }
}
