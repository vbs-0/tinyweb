use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use tinyweb::net::{parse_http_date, Client, CookieJar, Exchange, NetError, Request, Stream, Transport, WireRequest, WireResponse};

#[derive(Default)]
struct Log {
    connects: usize,
    sent: Vec<String>,
}

struct Mock {
    log: Rc<RefCell<Log>>,
    /// One scripted reply per request, in order.
    replies: Rc<RefCell<VecDeque<Vec<u8>>>>,
}

struct MockStream {
    log: Rc<RefCell<Log>>,
    replies: Rc<RefCell<VecDeque<Vec<u8>>>>,
    pending: Vec<u8>,
}

impl Stream for MockStream {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, NetError> {
        if self.pending.is_empty() {
            return Ok(0);
        }
        let n = buf.len().min(self.pending.len()).min(7);
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
    fn write_all(&mut self, data: &[u8]) -> Result<(), NetError> {
        self.log.borrow_mut().sent.push(String::from_utf8_lossy(data).into_owned());
        self.pending = self.replies.borrow_mut().pop_front().unwrap_or_default();
        Ok(())
    }
}

impl Transport for Mock {
    fn connect(&mut self, _secure: bool, _host: &str, _port: u16) -> Result<Box<dyn Stream>, NetError> {
        self.log.borrow_mut().connects += 1;
        Ok(Box::new(MockStream { log: self.log.clone(), replies: self.replies.clone(), pending: Vec::new() }))
    }
}

fn mock(replies: Vec<Vec<u8>>) -> (Mock, Rc<RefCell<Log>>) {
    let log = Rc::new(RefCell::new(Log::default()));
    (Mock { log: log.clone(), replies: Rc::new(RefCell::new(replies.into())) }, log)
}

fn ok(body: &str, extra: &str) -> Vec<u8> {
    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{extra}\r\n{body}", body.len()).into_bytes()
}

#[test]
fn a_plain_response_is_read_and_the_connection_is_reused() {
    let (mut t, log) = mock(vec![ok("hello", ""), ok("again", "")]);
    let mut client = Client::new();
    let a = client.fetch(&mut t, Request::get("http://example.com/a"), 0).unwrap();
    assert_eq!((a.status, a.body.as_slice()), (200, &b"hello"[..]));
    let b = client.fetch(&mut t, Request::get("http://example.com/b"), 0).unwrap();
    assert_eq!(b.body, b"again");
    assert_eq!(log.borrow().connects, 1, "keep-alive reuses the connection");
    assert!(log.borrow().sent[0].starts_with("GET /a HTTP/1.1\r\nHost: example.com\r\n"));
    assert!(log.borrow().sent[0].contains("Accept-Encoding: gzip, deflate"));
}

#[test]
fn chunked_bodies_are_decoded() {
    let reply = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\nTrailer: x\r\n\r\n".to_vec();
    let (mut t, _) = mock(vec![reply]);
    let r = Client::new().fetch(&mut t, Request::get("http://h/"), 0).unwrap();
    assert_eq!(r.body, b"hello world");
}

#[test]
fn gzip_and_deflate_bodies_are_decompressed() {
    let raw = b"compress me compress me compress me".to_vec();
    let mut gz = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
    gz.extend(miniz_oxide::deflate::compress_to_vec(&raw, 6));
    gz.extend([0u8; 8]);
    let reply = |body: &[u8], enc: &str| {
        let mut r = format!("HTTP/1.1 200 OK\r\nContent-Encoding: {enc}\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
        r.extend_from_slice(body);
        r
    };
    let zl = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
    let (mut t, _) = mock(vec![reply(&gz, "gzip"), reply(&zl, "deflate")]);
    let mut client = Client::new();
    assert_eq!(client.fetch(&mut t, Request::get("http://h/a"), 0).unwrap().body, raw);
    assert_eq!(client.fetch(&mut t, Request::get("http://h/b"), 0).unwrap().body, raw);
}

#[test]
fn redirects_follow_the_method_rules_and_carry_cookies() {
    let first = b"HTTP/1.1 302 Found\r\nLocation: /next?x=1\r\nSet-Cookie: sid=abc; Path=/\r\nContent-Length: 0\r\n\r\n".to_vec();
    let (mut t, log) = mock(vec![first, ok("done", "")]);
    let mut client = Client::new();
    let req = Request { method: "POST".into(), url: "http://h.com/form".into(), headers: vec![("Content-Type".into(), "application/x-www-form-urlencoded".into())], body: b"a=1".to_vec() };
    let r = client.fetch(&mut t, req, 0).unwrap();
    assert_eq!((r.status, r.url.as_str()), (200, "http://h.com/next?x=1"));
    let sent = log.borrow().sent.clone();
    assert!(sent[0].starts_with("POST /form HTTP/1.1") && sent[0].contains("Content-Length: 3") && sent[0].ends_with("a=1"));
    assert!(sent[1].starts_with("GET /next?x=1 HTTP/1.1") && sent[1].contains("Cookie: sid=abc"), "{}", sent[1]);
    assert!(!sent[1].contains("Content-Type"), "a 302 turns the POST into a bodyless GET");
}

#[test]
fn a_redirect_loop_gives_up() {
    let hop = b"HTTP/1.1 301 Moved\r\nLocation: /loop\r\nContent-Length: 0\r\n\r\n".to_vec();
    let (mut t, _) = mock(vec![hop; 20]);
    assert_eq!(Client::new().fetch(&mut t, Request::get("http://h/loop"), 0).unwrap_err(), NetError::TooManyRedirects);
}

#[test]
fn oversized_bodies_are_refused() {
    let (mut t, _) = mock(vec![ok(&"x".repeat(5000), "")]);
    let mut client = Client::new();
    client.max_body = 1000;
    assert_eq!(client.fetch(&mut t, Request::get("http://h/"), 0).unwrap_err(), NetError::TooLarge);
}

#[test]
fn cookies_follow_domain_path_expiry_and_secure_rules() {
    let mut jar = CookieJar::default();
    jar.store("https://www.example.com/a/b", "a=1; Domain=example.com; Path=/a", 100);
    jar.store("https://www.example.com/a/b", "b=2; Secure; HttpOnly", 100);
    jar.store("https://www.example.com/a/b", "c=3; Max-Age=10", 100);
    jar.store("https://www.example.com/", "evil=1; Domain=com", 100);
    assert_eq!(jar.header("https://api.example.com/a/x", 105).as_deref(), Some("a=1"), "domain cookie reaches subdomains, host-only ones do not");
    let both = jar.header("https://www.example.com/a/b", 105).unwrap();
    assert!(both.contains("a=1") && both.contains("b=2") && both.contains("c=3"), "{both}");
    assert!(jar.header("http://www.example.com/a/b", 105).unwrap().find("b=2").is_none(), "Secure stays off plain http");
    assert!(jar.header("https://www.example.com/a/b", 200).unwrap().find("c=3").is_none(), "expired");
    assert!(!jar.document_cookie("https://www.example.com/a/b", 105).contains("b=2"), "HttpOnly is hidden from scripts");
    assert!(jar.header("https://www.example.com/other", 105).unwrap_or_default().find("a=1").is_none(), "path scoping");
    jar.store("https://www.example.com/a/b", "a=; Domain=example.com; Path=/a; Max-Age=0", 106);
    assert!(jar.header("https://www.example.com/a/b", 107).unwrap().find("a=1").is_none(), "Max-Age=0 deletes");
}

#[test]
fn http_dates_parse() {
    assert_eq!(parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784_111_777));
    assert_eq!(parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT"), Some(784_111_777));
    assert_eq!(parse_http_date("garbage"), None);
}

struct Host {
    seen: Vec<(String, String, Vec<(String, String)>, Vec<u8>)>,
    replies: VecDeque<WireResponse>,
}

impl Exchange for Host {
    fn exchange(&mut self, r: &WireRequest) -> Result<WireResponse, NetError> {
        self.seen.push((r.method.to_string(), r.url.to_string(), r.headers.to_vec(), r.body.to_vec()));
        self.replies.pop_front().ok_or(NetError::Io)
    }
}

fn wire(status: u16, headers: &[(&str, &str)], body: &[u8]) -> WireResponse {
    WireResponse { status, headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), body: body.to_vec() }
}

#[test]
fn a_host_exchange_gets_cookies_redirects_and_decoding_from_the_client() {
    let raw = b"zip zip zip zip zip zip".to_vec();
    let mut gz = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
    gz.extend(miniz_oxide::deflate::compress_to_vec(&raw, 6));
    gz.extend([0u8; 8]);
    let mut host = Host {
        seen: Vec::new(),
        replies: VecDeque::from(vec![
            wire(303, &[("Location", "/done"), ("Set-Cookie", "a=1; Path=/"), ("Set-Cookie", "b=2; Path=/")], b""),
            wire(200, &[("Content-Encoding", "gzip")], &gz),
        ]),
    };
    let mut client = Client::new();
    let req = Request { method: "POST".into(), url: "https://h.example/form?x=1".into(), headers: vec![("Content-Type".into(), "text/plain".into()), ("Accept".into(), "text/html".into())], body: b"hi".to_vec() };
    let r = client.fetch_via(&mut host, req, 0).unwrap();
    assert_eq!((r.status, r.body.as_slice(), r.url.as_str()), (200, raw.as_slice(), "https://h.example/done"));
    let (first, second) = (&host.seen[0], &host.seen[1]);
    assert_eq!((first.0.as_str(), first.3.as_slice()), ("POST", &b"hi"[..]));
    assert!(first.2.iter().any(|(k, v)| k == "Accept" && v == "text/html"), "a caller header replaces the default");
    assert!(first.2.iter().any(|(k, v)| k == "Accept-Encoding" && v.contains("gzip")));
    assert_eq!((second.0.as_str(), second.1.as_str(), second.3.len()), ("GET", "https://h.example/done", 0), "303 turns the POST into a bodyless GET");
    assert!(second.2.iter().any(|(k, v)| k == "Cookie" && v.contains("a=1") && v.contains("b=2")), "{:?}", second.2);
}
