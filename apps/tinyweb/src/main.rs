//! `tinyweb <url or file>`: the tinyweb engine in a TinyOS window.
//!
//! A normal Linux/musl program. It reaches TinyOS only through the custom syscalls the kernel offers
//! every program: 530-534 run HTTP and HTTPS requests on the host without blocking (504/505 are the
//! older blocking fetch), and 520-523 are the program window (see kernel/src/gfx.rs). Pages run
//! JavaScript through Boa (js.rs). While a request is in flight the program keeps drawing a progress
//! bar and listening for Escape, the Stop button and the close button (`pump`).

mod js;
mod pagecache;

use std::arch::asm;
use std::cell::{Cell, RefCell};
use std::ffi::CString;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use pagecache::PageCache;
use tinyweb::html::ParseOptions;
use tinyweb::net::{Client, Exchange, NetError, Request, Stream, Transport, WireRequest, WireResponse};
use tinyweb::{url, Action, Canvas, Images, Key, Page, Resources};

const W: usize = 960;
const H: usize = 640;
const TOP: i32 = 30;
const SCROLLBAR: i32 = 10;
const BACK: (i32, i32) = (6, 48);
const FORWARD: (i32, i32) = (58, 40);
const RELOAD: (i32, i32) = (102, 64);
const FIELD_X: i32 = 166;
const STATUS_W: i32 = 250;
const START_PAGE: &str = "<title>tinyweb</title><body style='font-family:sans-serif;max-width:560px;margin:56px auto;text-align:center;color:#1b2230'>\
<h1 style='font-size:46px;margin:0 0 4px'>tinyweb</h1>\
<p style='color:#555;margin:0 0 26px'>The browser engine of TinyOS, written from scratch in Rust.</p>\
<form action='https://html.duckduckgo.com/html/' method='get'><input type='text' name='q' placeholder='Search the web' style='width:68%;font-size:16px;padding:8px'> \
<button type='submit' style='font-size:16px;padding:8px 14px'>Search</button></form>\
<p style='margin-top:30px'><a href='http://example.com/'>example.com</a> &middot; <a href='https://news.ycombinator.com/'>Hacker News</a> &middot; \
<a href='https://en.wikipedia.org/wiki/Rust_(programming_language)'>Wikipedia</a></p>\
<p style='color:#777;font-size:13px'>Ctrl+L or click the address bar to type an address. Escape stops a load, Backspace goes back, space and the wheel scroll.</p></body>";

unsafe fn syscall(number: usize, a: usize, b: usize, c: usize) -> isize {
    let result: isize;
    asm!("syscall", inlateout("rax") number as isize => result, in("rdi") a, in("rsi") b, in("rdx") c,
         lateout("rcx") _, lateout("r11") _, options(nostack));
    result
}

thread_local! {
    static START: Instant = Instant::now();
    static CLIENT: RefCell<Client> = RefCell::new(Client::new());
    /// Set when the user stops a load (Escape, the Stop button) or closes the window.
    static ABORT: Cell<bool> = const { Cell::new(false) };
    static QUIT: Cell<bool> = const { Cell::new(false) };
    /// The host cannot do requests for us (real hardware): use in-guest sockets instead.
    static HOST_OFF: Cell<bool> = const { Cell::new(false) };
    static STATUS: RefCell<String> = const { RefCell::new(String::new()) };
}

/// The window's pixels, so `pump` can draw progress from deep inside a network call.
static PIXELS: AtomicUsize = AtomicUsize::new(0);

fn set_status(text: &str) {
    STATUS.with(|s| *s.borrow_mut() = text.to_string());
}

fn host_of(address: &str) -> &str {
    address.split("://").nth(1).unwrap_or(address).split(['/', '?', '#']).next().unwrap_or(address)
}

fn kib(bytes: u64) -> String {
    if bytes >= 1 << 20 { format!("{:.1} MB", bytes as f64 / 1_048_576.0) } else { format!("{} KB", bytes.div_ceil(1024)) }
}

/// Draws the loading indicator (progress strip, spinner, status text) straight into the window and
/// presents it.
fn draw_loading(received: u64, total: u64) {
    let ptr = PIXELS.load(Ordering::Relaxed) as *mut u32;
    if ptr.is_null() {
        return;
    }
    let pixels = unsafe { std::slice::from_raw_parts_mut(ptr, W * H) };
    let mut canvas = Canvas { pixels, width: W, height: H };
    let ms = START.with(|s| s.elapsed().as_millis()) as i32;
    canvas.fill_rect(0, TOP - 3, W as i32, 3, 0xff1b_2230);
    if total > 0 {
        let filled = (W as u64 * received.min(total) / total) as i32;
        canvas.fill_rect(0, TOP - 3, filled, 3, 0xff4a_d68b);
    } else {
        let segment = 180;
        let start = (ms / 4) % (W as i32 + segment) - segment;
        let (from, to) = (start.max(0), (start + segment).min(W as i32));
        canvas.fill_rect(from, TOP - 3, (to - from).max(0), 3, 0xff4a_d68b);
    }
    let right = W as i32 - 8;
    canvas.fill_rect(right - STATUS_W - 34, 4, STATUS_W + 34, 22, 0xff0d_121b);
    let (cx, cy) = (right - 17, 15);
    const DOTS: [(i32, i32); 8] = [(0, -7), (5, -5), (7, 0), (5, 5), (0, 7), (-5, 5), (-7, 0), (-5, -5)];
    let head = (ms / 90) as usize % 8;
    for (i, (dx, dy)) in DOTS.iter().enumerate() {
        let age = (head + 8 - i) % 8;
        let shade = 0xff - (age as u32 * 0x1c).min(0xb0);
        canvas.fill_rect(cx + dx - 1, cy + dy - 1, 3, 3, 0xff00_0000 | (shade / 3) << 16 | shade << 8 | (shade / 2));
    }
    let mut text = STATUS.with(|s| s.borrow().clone());
    if received > 0 {
        text = if total > 0 { format!("{text}  {} / {}", kib(received), kib(total)) } else { format!("{text}  {}", kib(received)) };
    }
    let room = (STATUS_W / 8) as usize;
    let shown: String = text.chars().take(room).collect();
    canvas.draw_text(right - 34 - shown.chars().count() as i32 * 8, 7, &shown, 16, 0xff4a_d68b);
}

/// Called while waiting on the network: presents progress, waits a moment for events and reports
/// whether to keep going. Escape, the Stop button and the close button end the wait.
fn pump(job: Option<usize>) -> bool {
    if ABORT.with(|a| a.get()) {
        return false;
    }
    let mut event = [0u32; 4];
    let got = unsafe { syscall(522, event.as_mut_ptr() as usize, 16, 0) };
    if got > 0 {
        let (kind, x, y, value) = (event[0], event[1] as i32, event[2] as i32, event[3]);
        let stop = match kind {
            4 => {
                QUIT.with(|q| q.set(true));
                true
            }
            1 => x as u8 == 27,
            3 => value == 0x101 && (0..TOP).contains(&y) && toolbar_hit(x) == Some(Tool::Stop),
            _ => false,
        };
        if stop {
            ABORT.with(|a| a.set(true));
            return false;
        }
    }
    let (received, total) = match job {
        Some(job) => unsafe { (syscall(534, job, 0, 0).max(0) as u64, syscall(534, job, 1, 0).max(0) as u64) },
        None => (0, 0),
    };
    draw_loading(received, total);
    unsafe { syscall(521, 0, 0, 0) };
    true
}

/// Fetches a URL through the kernel's blocking fetch; returns the HTTP status and the body.
fn fetch(address: &str) -> Option<(u16, Vec<u8>)> {
    let c = CString::new(address).ok()?;
    let packed = unsafe { syscall(504, c.as_ptr() as usize, 0, 0) };
    if packed < 0 {
        return None;
    }
    let (status, length) = ((packed >> 32) as u16, (packed & 0xffff_ffff) as usize);
    let mut body = vec![0u8; length];
    let mut done = 0;
    while done < length {
        let got = unsafe { syscall(505, done, body.as_mut_ptr() as usize + done, length - done) };
        if got <= 0 {
            break;
        }
        done += got as usize;
    }
    body.truncate(done);
    Some((status, body))
}

fn read_job(job: usize, kind: usize, length: usize) -> Vec<u8> {
    let mut out = vec![0u8; length];
    let mut done = 0;
    while done < length {
        let got = unsafe { syscall(532, job | (kind << 32), out.as_mut_ptr() as usize + done, length - done) };
        if got <= 0 {
            break;
        }
        done += got as usize;
    }
    out.truncate(done);
    out
}

/// HTTP and HTTPS exchanges done by the host (the emulator) on a worker thread, polled from here so
/// the window stays alive. See emu/src/fetch.rs.
/// Starts one request on the host. Splitting start from finish lets the image loader start every
/// request first and wait for the batch, instead of one network round trip per image.
fn host_start(r: &WireRequest) -> Result<usize, NetError> {
    if HOST_OFF.with(|h| h.get()) {
        return Err(NetError::Connect);
    }
    let mut blob = Vec::with_capacity(r.url.len() + r.body.len() + 512);
    blob.extend_from_slice(r.method.as_bytes());
    blob.push(0);
    blob.extend_from_slice(r.url.as_bytes());
    blob.push(0);
    for (i, (name, value)) in r.headers.iter().enumerate() {
        if i > 0 {
            blob.push(b'\n');
        }
        blob.extend_from_slice(name.as_bytes());
        blob.extend_from_slice(b": ");
        blob.extend_from_slice(value.replace(['\r', '\n'], " ").as_bytes());
    }
    blob.push(0);
    blob.extend_from_slice(&(r.body.len() as u32).to_le_bytes());
    blob.extend_from_slice(r.body);
    let job = unsafe { syscall(530, blob.as_ptr() as usize, blob.len(), 0) };
    if job == -38 {
        HOST_OFF.with(|h| h.set(true));
        return Err(NetError::Connect);
    }
    if job < 0 {
        return Err(NetError::Connect);
    }
    Ok(job as usize)
}

fn host_poll(job: usize) -> i64 {
    unsafe { syscall(531, job, 0, 0) as i64 }
}

fn host_result(job: usize, packed: i64) -> WireResponse {
    let header_length = unsafe { syscall(534, job, 2, 0) }.max(0) as usize;
    let header_text = read_job(job, 0, header_length);
    let body = read_job(job, 1, (packed & 0xffff_ffff) as usize);
    unsafe { syscall(533, job, 0, 0) };
    let headers = String::from_utf8_lossy(&header_text)
        .lines()
        .filter_map(|line| line.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
        .collect();
    WireResponse { status: (packed >> 32) as u16, headers, body }
}

struct Host;

impl Exchange for Host {
    fn exchange(&mut self, r: &WireRequest) -> Result<WireResponse, NetError> {
        let job = host_start(r)?;
        set_status(&format!("Loading {}", host_of(r.url)));
        let started = Instant::now();
        loop {
            let got = host_poll(job);
            if got != -11 {
                if got < 0 {
                    unsafe { syscall(533, job, 0, 0) };
                    return Err(NetError::Io);
                }
                return Ok(host_result(job, got));
            }
            if started.elapsed() > Duration::from_secs(15) || !pump(Some(job)) {
                unsafe { syscall(533, job, 0, 0) };
                return Err(NetError::Io);
            }
        }
    }
}

/// Starts every URL at once, then waits for the batch. The old code waited for each image before
/// starting the next, so 23 images cost 23 serial network round trips (3.1 s on the test page).
fn fetch_all(urls: &[String]) -> Vec<Option<(u16, Vec<u8>)>> {
    if urls.is_empty() {
        return Vec::new();
    }
    if HOST_OFF.with(|h| h.get()) {
        return urls.iter().map(|url| Net::image_bytes(url).map(|body| (200, body))).collect();
    }
    let mut jobs: Vec<Option<usize>> = Vec::new();
    for url in urls {
        let req = Request {
            method: "GET".to_string(),
            url: url.clone(),
            headers: vec![("X-TinyWeb-Follow".to_string(), "1".to_string())],
            body: Vec::new(),
        };
        let (method, target, headers, body) = CLIENT.with(|c| {
            let mut client = c.borrow_mut();
            let headers = client.prepare_headers(&req, now());
            (req.method.clone(), req.url.clone(), headers, req.body.clone())
        });
        jobs.push(host_start(&WireRequest { method: &method, url: &target, headers: &headers, body: &body }).ok());
    }
    let started = Instant::now();
    let mut done: Vec<Option<(u16, Vec<u8>)>> = vec![None; urls.len()];
    loop {
        let mut pending = 0usize;
        for (i, job) in jobs.iter_mut().enumerate() {
            let Some(handle) = *job else { continue };
            let got = host_poll(handle);
            if got == -11 {
                pending += 1;
                continue;
            }
            *job = None;
            if got > 0 {
                done[i] = Some(((got >> 32) as u16, read_job(handle, 1, (got & 0xffff_ffff) as usize)));
            }
            unsafe { syscall(533, handle, 0, 0) };
        }
        if pending == 0 {
            break;
        }
        set_status(&format!("Images {}/{}", urls.len() - pending, urls.len()));
        let active = jobs.iter().flatten().copied().next();
        if started.elapsed() > Duration::from_secs(10) || !pump(active) {
            for job in jobs.iter_mut().flatten() {
                unsafe { syscall(533, *job, 0, 0) };
            }
            break;
        }
    }
    done
}

struct TcpConn(std::net::TcpStream);

impl Stream for TcpConn {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, NetError> {
        use std::io::Read;
        loop {
            match self.0.read(buf) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::Interrupted => {
                    if !pump(None) {
                        return Err(NetError::Io);
                    }
                }
                Err(_) => return Err(NetError::Io),
            }
        }
    }
    fn write_all(&mut self, data: &[u8]) -> Result<(), NetError> {
        use std::io::Write;
        let mut sent = 0;
        while sent < data.len() {
            match self.0.write(&data[sent..]) {
                Ok(0) => return Err(NetError::Io),
                Ok(n) => sent += n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::Interrupted => {
                    if !pump(None) {
                        return Err(NetError::Io);
                    }
                }
                Err(_) => return Err(NetError::Io),
            }
        }
        Ok(())
    }
}

/// Plain TCP through the kernel's own sockets, for machines with no host to ask (https needs the host).
struct Tcp;

impl Transport for Tcp {
    fn connect(&mut self, secure: bool, host: &str, port: u16) -> Result<Box<dyn Stream>, NetError> {
        if secure {
            return Err(NetError::Connect);
        }
        set_status(&format!("Connecting to {host}"));
        let stream = std::net::TcpStream::connect((host, port)).map_err(|_| NetError::Connect)?;
        let _ = stream.set_nonblocking(true);
        Ok(Box::new(TcpConn(stream)))
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// `document.cookie` for scripts: reads the jar, or stores a `Set-Cookie`-style string first.
fn cookies(address: &str, set: Option<&str>) -> String {
    CLIENT.with(|c| {
        let mut client = c.borrow_mut();
        if let Some(set) = set {
            client.jar.store(address, set, now());
        }
        client.jar.document_cookie(address, now())
    })
}

/// A full HTTP request: `(status, body, content type, final address)`. The host does the transfer
/// when there is one (no freezing, TLS, every method); otherwise in-guest sockets for plain http,
/// and the kernel's blocking fetch as the last resort for https.
fn request(method: &str, address: &str, body: Option<Vec<u8>>, content_type: Option<&str>) -> Option<(u16, Vec<u8>, String, String)> {
    let make = || Request {
        method: method.to_string(),
        url: address.to_string(),
        headers: content_type.map(|t| vec![("Content-Type".to_string(), t.to_string())]).unwrap_or_default(),
        body: body.clone().unwrap_or_default(),
    };
    let finish = |r: tinyweb::net::Response| {
        let kind = r.header("content-type").unwrap_or("").to_string();
        (r.status, r.body, kind, r.url)
    };
    if !address.starts_with("http") {
        return None;
    }
    if !HOST_OFF.with(|h| h.get()) {
        match CLIENT.with(|c| c.borrow_mut().fetch_via(&mut Host, make(), now())) {
            Ok(r) => return Some(finish(r)),
            Err(NetError::Connect) => {}
            Err(error) => {
                println!("tinyweb: {address}: {error:?}");
                return None;
            }
        }
    }
    if address.starts_with("http://") {
        match CLIENT.with(|c| c.borrow_mut().fetch(&mut Tcp, make(), now())) {
            Ok(r) => return Some(finish(r)),
            Err(NetError::Io) if ABORT.with(|a| a.get()) => return None,
            Err(error) => println!("tinyweb: tcp client failed ({error:?}), using the kernel fetch"),
        }
    }
    fetch(address).map(|(status, body)| (status, body, String::new(), address.to_string()))
}

/// What scripts' `fetch` and `XMLHttpRequest` use.
fn http(method: &str, address: &str, body: Option<Vec<u8>>) -> Option<(u16, Vec<u8>, String)> {
    if let Some(path) = address.strip_prefix("file://") {
        return std::fs::read(path).ok().map(|b| (200, b, String::new()));
    }
    let kind = if body.is_some() { Some("application/x-www-form-urlencoded") } else { None };
    request(method, address, body, kind).map(|(status, body, kind, _)| (status, body, kind))
}

/// One in-flight script request. The host does each transfer on its own thread; a logical job is a
/// chain of host jobs when redirects are followed, so scripts see one job that ends at the final
/// response. `done` is set once the final response (or failure) is in.
struct JsJob {
    host: usize,
    started: Instant,
    head: Option<(u16, Vec<(String, String)>)>,
    streamed: bool,
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    hops: u32,
    done: Option<Result<(u16, Vec<u8>, String, String), ()>>,
}

thread_local! {
    static JS_JOBS: RefCell<Vec<Option<JsJob>>> = const { RefCell::new(Vec::new()) };
}

fn jsjob_alloc(job: JsJob) -> i64 {
    JS_JOBS.with(|t| {
        let mut table = t.borrow_mut();
        for (i, slot) in table.iter_mut().enumerate() {
            if slot.is_none() {
                *slot = Some(job);
                return (i + 1) as i64;
            }
        }
        table.push(Some(job));
        table.len() as i64
    })
}

/// Starts one hop of a script request on the host, with the cookie jar's headers applied.
fn jsjob_send(job: &mut JsJob) -> Result<(), ()> {
    let req = Request { method: job.method.clone(), url: job.url.clone(), headers: job.headers.clone(), body: job.body.clone() };
    let prepared = CLIENT.with(|c| c.borrow_mut().prepare_headers(&req, now()));
    match host_start(&WireRequest { method: &req.method, url: &req.url, headers: &prepared, body: &req.body }) {
        Ok(handle) => {
            job.host = handle;
            Ok(())
        }
        Err(_) => Err(()),
    }
}

/// `fetch` and `XMLHttpRequest` start here: headers arrive as newline-separated `name: value`
/// pairs, the body is already decoded bytes. `file:` reads finish synchronously inside a completed
/// job so the JavaScript side only ever deals with one shape.
fn jsjob_start(method: &str, address: &str, headers: &str, body: Option<Vec<u8>>) -> i64 {
    let bytes = body.unwrap_or_default();
    if let Some(path) = address.strip_prefix("file://") {
        let done = Some(match std::fs::read(path) {
            Ok(b) => Ok((200u16, b, String::new(), address.to_string())),
            Err(_) => Err(()),
        });
        return jsjob_alloc(JsJob { host: usize::MAX, started: Instant::now(), head: None, streamed: false, method: method.to_string(), url: address.to_string(), headers: Vec::new(), body: Vec::new(), hops: 0, done });
    }
    if !address.starts_with("http") || HOST_OFF.with(|h| h.get()) {
        return -1;
    }
    let mut hdrs: Vec<(String, String)> = headers.lines().filter_map(|line| line.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).filter(|(k, _)| !k.is_empty()).collect();
    if !bytes.is_empty() && !hdrs.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
        hdrs.push(("Content-Type".to_string(), "application/x-www-form-urlencoded".to_string()));
    }
    let mut job = JsJob { host: usize::MAX, started: Instant::now(), head: None, streamed: false, method: method.to_string(), url: address.to_string(), headers: hdrs, body: bytes, hops: 0, done: None };
    match jsjob_send(&mut job) {
        Ok(()) => jsjob_alloc(job),
        Err(()) => -1,
    }
}

/// Drives one job forward a step: nothing while the host is still transferring, a further hop on a
/// redirect (the same rules the synchronous loader follows), or completion with the body decoded.
fn jsjob_poll(id: i64) -> i64 {
    if id <= 0 {
        return -1;
    }
    JS_JOBS.with(|t| {
        let mut table = t.borrow_mut();
        let Some(slot) = table.get_mut(id as usize - 1) else { return -1 };
        let Some(job) = slot.as_mut() else { return -1 };
        if let Some(done) = &job.done {
            return if done.is_ok() { 1 } else { -1 };
        }
        if job.started.elapsed() > Duration::from_secs(20) {
            unsafe { syscall(533, job.host, 0, 0) };
            job.done = Some(Err(()));
            return -1;
        }
        // The head is read the moment it lands rather than at completion, so streaming
        // consumers can start on the first bytes, and redirects are answered without
        // downloading the body they would only discard.
        if job.head.is_none() {
            let status = unsafe { syscall(534, job.host, 3, 0) };
            if status > 0 {
                let header_len = unsafe { syscall(534, job.host, 2, 0) }.max(0) as usize;
                let raw_headers = read_job(job.host, 0, header_len);
                let headers: Vec<(String, String)> = String::from_utf8_lossy(&raw_headers)
                    .lines()
                    .filter_map(|line| line.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
                    .collect();
                job.head = Some((status as u16, headers));
            }
        }
        if let Some((status, headers)) = job.head.clone() {
            let header = |name: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone());
            let redirect = matches!(status, 301 | 302 | 303 | 307 | 308);
            if let Some(location) = header("location").filter(|_| redirect) {
                CLIENT.with(|c| c.borrow_mut().absorb_cookies(&job.url, &headers, now()));
                unsafe { syscall(533, job.host, 0, 0) };
                if job.hops < 10 {
                    job.hops += 1;
                    job.url = tinyweb::url::resolve(&job.url, &location);
                    if matches!(status, 301 | 302 | 303) && job.method != "HEAD" {
                        if job.method != "GET" {
                            job.method = "GET".to_string();
                        }
                        job.body.clear();
                        job.headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type") && !k.eq_ignore_ascii_case("content-length"));
                    }
                    job.head = None;
                    job.streamed = false;
                    return match jsjob_send(job) {
                        Ok(()) => 0,
                        Err(()) => {
                            job.done = Some(Err(()));
                            -1
                        }
                    };
                }
                job.done = Some(Err(()));
                return -1;
            }
        }
        let got = host_poll(job.host);
        if got == -11 {
            return 0;
        }
        if got < 0 {
            unsafe { syscall(533, job.host, 0, 0) };
            job.done = Some(Err(()));
            return -1;
        }
        if job.streamed {
            // Streamed jobs are finished inside jsjob_read once the reader has drained the
            // tail; closing here would throw away bytes that arrived but were never read.
            return 0;
        }
        let Some((status, headers)) = job.head.clone() else {
            unsafe { syscall(533, job.host, 0, 0) };
            job.done = Some(Err(()));
            return -1;
        };
        CLIENT.with(|c| c.borrow_mut().absorb_cookies(&job.url, &headers, now()));
        let header = |name: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone());
        let kind = header("content-type").unwrap_or_default();
        let body_len = unsafe { syscall(534, job.host, 4, 0) }.max(0) as usize;
        let body = read_job(job.host, 1, body_len);
        unsafe { syscall(533, job.host, 0, 0) };
        if body_len > 64 * 1024 * 1024 {
            job.done = Some(Err(()));
            return -1;
        }
        let decoded = CLIENT.with(|c| c.borrow().decode_body(header("content-encoding").as_deref(), body));
        match decoded {
            Ok(bytes) => {
                job.done = Some(Ok((status, bytes, kind, job.url.clone())));
                1
            }
            Err(_) => {
                job.done = Some(Err(()));
                -1
            }
        }
    })
}

/// The head of a response whose headers have landed: status and content type, or zeros while
/// the request is still on its way out.
fn jsjob_head(id: i64) -> (u16, String) {
    if id <= 0 {
        return (0, String::new());
    }
    JS_JOBS.with(|t| {
        let table = t.borrow();
        let Some(job) = table.get(id as usize - 1).and_then(|slot| slot.as_ref()) else { return (0, String::new()) };
        match &job.head {
            Some((status, headers)) => {
                let kind = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-type")).map(|(_, v)| v.clone()).unwrap_or_default();
                (*status, kind)
            }
            None => (0, String::new()),
        }
    })
}

/// Reads whatever body bytes have arrived since the last read, marking the job as streamed.
/// The flag says whether the transfer is over and everything was consumed.
fn jsjob_read(id: i64, max: usize) -> (Vec<u8>, bool) {
    if id <= 0 {
        return (Vec::new(), true);
    }
    JS_JOBS.with(|t| {
        let mut table = t.borrow_mut();
        let Some(job) = table.get_mut(id as usize - 1).and_then(|slot| slot.as_mut()) else { return (Vec::new(), true) };
        if job.done.is_some() {
            return (Vec::new(), true);
        }
        job.streamed = true;
        let chunk = read_job(job.host, 1, max);
        let over = host_poll(job.host) != -11;
        if over && chunk.is_empty() {
            unsafe { syscall(533, job.host, 0, 0) };
            let (status, kind) = match &job.head {
                Some((st, headers)) => (*st, headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-type")).map(|(_, v)| v.clone()).unwrap_or_default()),
                None => (0, String::new()),
            };
            job.done = Some(Ok((status, Vec::new(), kind, job.url.clone())));
            return (chunk, true);
        }
        (chunk, false)
    })
}

fn jsjob_finish(id: i64) -> Option<(u16, Vec<u8>, String, String)> {
    if id <= 0 {
        return None;
    }
    JS_JOBS.with(|t| t.borrow_mut().get_mut(id as usize - 1)?.take()?.done?.ok())
}

fn jsjob_abort(id: i64) {
    if id <= 0 {
        return;
    }
    JS_JOBS.with(|t| {
        if let Some(slot) = t.borrow_mut().get_mut(id as usize - 1) {
            if let Some(job) = slot.take() {
                if job.done.is_none() && job.host != usize::MAX {
                    unsafe { syscall(533, job.host, 0, 0) };
                }
            }
        }
    });
}

fn jsws_open(url: &str, protocols: &str) -> i64 {
    let mut blob = url.as_bytes().to_vec();
    blob.push(0);
    blob.extend_from_slice(protocols.as_bytes());
    let r = unsafe { syscall(555, blob.as_ptr() as usize, blob.len(), 0) as i64 };
    r
}

fn jsws_send(slot: i64, payload: &[u8], text: bool) -> i64 {
    unsafe { syscall(556, (slot as usize) | ((text as usize) << 32), payload.as_ptr() as usize, payload.len()) as i64 }
}

fn jsws_recv(slot: i64, out: &mut [u8]) -> i64 {
    unsafe { syscall(557, slot as usize, out.as_mut_ptr() as usize, out.len()) as i64 }
}

fn jsws_close(slot: i64) {
    unsafe { syscall(558, slot.max(0) as usize, 0, 0) };
}

const JS_GLUE: js::JobGlue = js::JobGlue { start: jsjob_start, poll: jsjob_poll, finish: jsjob_finish, abort: jsjob_abort, head: jsjob_head, read: jsjob_read, ws_open: jsws_open, ws_send: jsws_send, ws_recv: jsws_recv, ws_close: jsws_close };

struct Net {
    base: String,
    images: Images,
}

/// Images beyond these are skipped, so one page cannot exhaust the machine.
const MAX_IMAGES: usize = 40;
const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_IMAGE_PIXELS: i64 = 8_000_000;

impl Net {
    fn image_bytes(address: &str) -> Option<Vec<u8>> {
        if let Some(path) = address.strip_prefix("file://") {
            return std::fs::read(path).ok().filter(|b| b.len() <= MAX_IMAGE_BYTES);
        }
        let (status, body, _, _) = request("GET", address, None, None)?;
        (status == 200 && body.len() <= MAX_IMAGE_BYTES).then_some(body)
    }

    /// Fetches the page's images. Requests all start first, then results are collected, so a
    /// page with N images does not pay N serial network round trips.
    fn load_images(&mut self, page: &Page) -> usize {
        let mut wanted = page.image_sources();
        wanted.retain(|src| !self.images.has(src));
        if wanted.is_empty() {
            return 0;
        }
        let before = self.images.len();
        let mut budget: i64 = MAX_IMAGE_PIXELS - self.images.decoded_pixels() as i64;
        let sources: Vec<(String, String)> = wanted
            .into_iter()
            .take(MAX_IMAGES)
            .map(|src| (src.clone(), url::resolve(&self.base, &src)))
            .collect();
        let responses = fetch_all(&sources.iter().map(|(_, url)| url.clone()).collect::<Vec<_>>());
        for ((src, _), response) in sources.into_iter().zip(responses) {
            match response {
                Some((200, body)) if body.len() <= MAX_IMAGE_BYTES => {
                    self.images.add(&src, &body);
                    if let Some((w, h)) = self.images.image_size(&src) {
                        budget -= w as i64 * h as i64;
                        if budget < 0 {
                            break;
                        }
                    }
                }
                _ => self.images.load(&src, || None),
            }
        }
        self.images.len() - before
    }
}

impl Resources for Net {
    fn stylesheet(&mut self, href: &str) -> Option<String> {
        let address = url::resolve(&self.base, href);
        if !address.starts_with("http") {
            return std::fs::read_to_string(address.trim_start_matches("file://")).ok();
        }
        set_status("Styles");
        let (status, body, _, _) = request("GET", &address, None, None)?;
        (status == 200 && body.len() < 2_000_000).then(|| String::from_utf8_lossy(&body).into_owned())
    }
    fn image_size(&mut self, src: &str) -> Option<(i32, i32)> {
        self.images.image_size(src)
    }
    fn image(&self, src: &str) -> Option<(i32, i32, &[u32])> {
        self.images.image(src)
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

struct Browser {
    address: String,
    /// The source the current page was built from, kept so the page can be snapshotted into the
    /// back-forward cache at the moment it is left, with its final scroll position.
    html: String,
    input: String,
    editing: bool,
    page: Page,
    net: Net,
    js: Option<js::Js>,
    scroll: i32,
    /// Whether the user has clicked or typed on this page. Chrome's history-manipulation
    /// intervention is the model here: a page the user never interacted with does not earn a
    /// history entry when its own scripts navigate away, because going Back to it would only
    /// throw the user forward again.
    interacted: bool,
    history: Vec<String>,
    forward: Vec<String>,
    loading: bool,
    /// Pages kept for Back/Forward: restoring one is a few copies instead of a network round
    /// trip, and a site's loader script does not run again.
    pages: PageCache,
    /// When page timers next need running. Evaluated JS costs real time, so the loop does not
    /// touch the engine until this falls due (a pointer moving over the page used to run every
    /// timer check, and with it a script evaluation, on each motion event).
    js_due: Option<Instant>,
    /// The latest pointer position in page coordinates, waiting for the next hover-processing
    /// slot. Motion events arrive far faster than hover feedback can be perceived, so they are
    /// coalesced here and hit-testing plus any restyle runs at frame rate instead of per event.
    pointer_pending: Option<(i32, i32)>,
    hovered_at: Instant,
}

/// The DejaVu typefaces baked into the program: regular, bold and monospace, 192 KB together.
fn install_fonts(page: &mut Page) {
    use tinyweb::text::Face;
    page.fonts_mut().install(include_bytes!("../fonts/DejaVuSans.ttf") as &'static [u8], Face::Regular);
    page.fonts_mut().install(include_bytes!("../fonts/DejaVuSans-Bold.ttf") as &'static [u8], Face::Bold);
    page.fonts_mut().install(include_bytes!("../fonts/DejaVuSansMono.ttf") as &'static [u8], Face::Mono);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Back,
    Forward,
    Stop,
    Reload,
    Field,
}

/// Click targets. They match the rectangles `draw()` paints: Back 6..54, Fwd 58..98,
/// Reload/Stop 102..166, address field from 166. (The old range reached through the address bar,
/// so clicking the address during a load cancelled it.)
fn toolbar_hit(x: i32) -> Option<Tool> {
    if (BACK.0..BACK.0 + BACK.1).contains(&x) {
        Some(Tool::Back)
    } else if (FORWARD.0..FORWARD.0 + FORWARD.1).contains(&x) {
        Some(Tool::Forward)
    } else if (RELOAD.0..RELOAD.0 + RELOAD.1).contains(&x) {
        Some(Tool::Reload)
    } else if x >= FIELD_X {
        Some(Tool::Field)
    } else {
        None
    }
}

fn key_name(key: u8) -> (&'static str, u32) {
    match key {
        b'\n' | b'\r' => ("Enter", 13),
        8 | 127 => ("Backspace", 8),
        9 => ("Tab", 9),
        27 => ("Escape", 27),
        0x81 => ("ArrowUp", 38),
        0x82 => ("ArrowDown", 40),
        0x83 => ("ArrowLeft", 37),
        0x84 => ("ArrowRight", 39),
        _ => ("", key as u32),
    }
}

impl Browser {
    fn viewport(&self) -> i32 {
        H as i32 - TOP
    }

    fn max_scroll(&self) -> i32 {
        (self.page.height() - self.viewport()).max(0)
    }

    fn scroll_by(&mut self, delta: i32) {
        self.scroll = (self.scroll + delta).clamp(0, self.max_scroll());
    }

    /// Lets scripts see where the page is scrolled and how big the window is.
    fn tell_js(&mut self) {
        let (viewport, scroll) = (self.viewport(), self.scroll);
        if let Some(js) = &mut self.js {
            js.set_viewport(W as i32 - SCROLLBAR, viewport, scroll);
        }
    }

    fn present(&self, canvas: &mut Canvas, window: bool) {
        self.draw(canvas);
        if window {
            unsafe { syscall(521, 0, 0, 0) };
        }
    }

    /// Loads new images and lays the page out again until nothing new turns up.
    /// Hit-tests the coalesced pointer position at most once per frame interval. Returns true
    /// when the hover change actually restyled something, so the caller repaints only then.
    fn process_pointer(&mut self) -> bool {
        let Some((x, y)) = self.pointer_pending else { return false };
        if self.hovered_at.elapsed() < Duration::from_millis(30) {
            return false;
        }
        self.pointer_pending = None;
        self.hovered_at = Instant::now();
        let hover = self.page.hit_test(x, y, self.scroll);
        self.page.set_hover(hover);
        self.page.is_stale()
    }

    fn stats_beat(&mut self) {
        static mut LAST: Option<Instant> = None;
        unsafe {
            let due = LAST.map_or(true, |t: Instant| t.elapsed() > Duration::from_secs(15));
            if due {
                LAST = Some(Instant::now());
                let jobs = JS_JOBS.with(|t| t.borrow().iter().filter(|j| j.is_some()).count());
                let nodes = self.page.node_count();
                eprintln!("tinyweb-stats: jobs={jobs} nodes={nodes}");
            }
        }
    }

    fn settle(&mut self) {
        self.page.refresh(&mut self.net);
        for _ in 0..3 {
            if ABORT.with(|a| a.get()) || self.net.load_images(&self.page) == 0 {
                break;
            }
            self.page.invalidate();
            self.page.refresh(&mut self.net);
        }
        self.scroll = self.scroll.min(self.max_scroll());
    }

    fn load_page(&mut self, address: &str, html: &str, canvas: &mut Canvas, window: bool) {
        let mut fonts = self.page.take_fonts();
        self.net = Net { base: address.to_string(), images: Images::new() };
        set_status("Styles");
        self.page = Page::parse_with(address, html, ParseOptions { scripting: true }, &mut self.net);
        if fonts.has_fonts() {
            self.page.install_fonts(std::mem::take(&mut fonts));
        } else {
            install_fonts(&mut self.page);
        }
        self.page.set_viewport_height(H as i32 - TOP);
        self.page.layout(W as i32 - SCROLLBAR, &mut self.net);
        self.address = address.to_string();
        self.html = html.to_string();
        self.input = self.address.clone();
        self.editing = false;
        self.interacted = false;
        self.scroll = 0;
        set_status("Scripts");
        self.present(canvas, window);
        self.js = None;
        if !address.starts_with("about:") && !ABORT.with(|a| a.get()) {
            let mut engine = js::Js::new(http, cookies, JS_GLUE);
            engine.set_viewport(W as i32 - SCROLLBAR, self.viewport(), 0);
            engine.run_page(&mut self.page);
            self.js = Some(engine);
        }
        self.present(canvas, window);
        self.settle();
        println!("tinyweb: {} images decoded", self.net.images.len());
        self.apply_js();
    }

    /// Snapshots the page being left into the back-forward cache. Done at departure rather than
    /// on arrival so the snapshot carries the scroll position the user actually left it at, and
    /// so a page restored earlier is cached again when it is left again.
    fn cache_departing(&mut self) {
        if self.address.starts_with("about:") || self.address.starts_with("file:") || self.html.is_empty() {
            return;
        }
        self.pages.insert(pagecache::Snapshot { address: self.address.clone(), html: self.html.clone(), images: self.net.images.snapshot(), scroll: self.scroll });
    }

    fn restore(&mut self, snapshot: pagecache::Snapshot, canvas: &mut Canvas, window: bool) {
        let mut fonts = self.page.take_fonts();
        self.net = Net { base: snapshot.address.clone(), images: Images::new() };
        self.net.images.restore(&snapshot.images);
        self.page = Page::parse_with(&snapshot.address, &snapshot.html, ParseOptions { scripting: true }, &mut self.net);
        if fonts.has_fonts() {
            self.page.install_fonts(std::mem::take(&mut fonts));
        } else {
            install_fonts(&mut self.page);
        }
        self.page.set_viewport_height(self.viewport());
        self.page.layout(W as i32 - SCROLLBAR, &mut self.net);
        self.address = snapshot.address.clone();
        self.html = snapshot.html.clone();
        self.input = self.address.clone();
        self.editing = false;
        self.interacted = false;
        self.scroll = snapshot.scroll.min(self.max_scroll());
        self.js = None;
        self.js_due = None;
        set_status("");
        self.present(canvas, window);
        println!("tinyweb: restored {} from the page cache", snapshot.address);
    }

    fn open(&mut self, target: &str, record: bool, gesture: bool, canvas: &mut Canvas, window: bool) {
        self.navigate(target, "GET", None, record, gesture, canvas, window);
    }

    fn navigate(&mut self, target: &str, method: &str, body: Option<Vec<u8>>, record: bool, gesture: bool, canvas: &mut Canvas, window: bool) {
        ABORT.with(|a| a.set(false));
        self.loading = true;
        let mut address = if target.contains("://") || target.starts_with("about:") { target.to_string() } else if target.starts_with('/') { format!("file://{target}") } else { format!("http://{target}") };
        set_status(&format!("Loading {}", host_of(&address)));
        self.present(canvas, window);
        let mut post_body = None;
        if let (true, Some(body)) = (method != "GET", body.as_ref()) {
            post_body = Some(body.clone());
        }
        let html = if address == "about:start" {
            Some(START_PAGE.to_string())
        } else if let Some(path) = address.strip_prefix("file://") {
            Some(std::fs::read_to_string(path).unwrap_or_else(|_| format!("<h2>Cannot read {}</h2>", escape(path))))
        } else {
            let content_type = post_body.as_ref().map(|_| "application/x-www-form-urlencoded");
            match request(if post_body.is_some() { method } else { "GET" }, &address, post_body, content_type) {
                Some((status, body, kind, final_url)) if status < 400 => {
                    address = final_url;
                    Some(tinyweb::charset::decode(&body, Some(kind.as_str()).filter(|k| !k.is_empty())))
                }
                Some((status, body, kind, _)) => {
                    // Error pages with a body (404 pages, API errors) are still pages.
                    let text = tinyweb::charset::decode(&body, Some(kind.as_str()).filter(|k| !k.is_empty()));
                    Some(if text.trim().is_empty() { format!("<h2>HTTP {status}</h2><p>{}</p>", escape(&address)) } else { text })
                }
                None if ABORT.with(|a| a.get()) => None,
                None => Some(format!("<h2>Could not load the page</h2><p>{}</p><p>Is the network up?</p>", escape(&address))),
            }
        };
        let Some(html) = html else {
            self.loading = false;
            set_status("Stopped");
            println!("tinyweb: load stopped");
            self.present(canvas, window);
            return;
        };
        if record {
            // A navigation the user did not ask for — a timer or loader script — only earns the
            // page being left a history entry if the user interacted with that page. Otherwise
            // Back would land on a redirector that throws the user forward again, which is the
            // loop Chrome's history-manipulation intervention exists to break.
            let voluntary = gesture || self.interacted;
            if voluntary && !self.address.is_empty() && self.address != address && self.history.last() != Some(&self.address) {
                self.history.push(self.address.clone());
            }
            self.forward.clear();
        }
        self.cache_departing();
        self.load_page(&address, &html, canvas, window);
        self.loading = false;
        set_status("");
        self.present(canvas, window);
    }

    fn back(&mut self, canvas: &mut Canvas, window: bool) {
        if let Some(previous) = self.history.pop() {
            let current = self.address.clone();
            self.cache_departing();
            if let Some(snapshot) = self.pages.take(&previous) {
                self.restore(snapshot, canvas, window);
            } else {
                self.open(&previous, false, false, canvas, window);
            }
            if ABORT.with(|a| a.get()) {
                self.history.push(previous);
            } else {
                // A reloaded page that now redirects somewhere else is a stale entry: dropping it
                // is what lets pressing Back again escape the loop instead of reloading the same
                // redirect forever.
                if self.forward.last() != Some(&current) {
                    self.forward.push(current);
                }
            }
        }
    }

    fn forward(&mut self, canvas: &mut Canvas, window: bool) {
        if let Some(next) = self.forward.pop() {
            let current = self.address.clone();
            self.cache_departing();
            if let Some(snapshot) = self.pages.take(&next) {
                self.restore(snapshot, canvas, window);
            } else {
                self.open(&next, false, false, canvas, window);
            }
            if !ABORT.with(|a| a.get()) {
                if self.history.last() != Some(&current) {
                    self.history.push(current);
                }
            } else {
                self.forward.push(next);
            }
        }
    }

    fn reload(&mut self, canvas: &mut Canvas, window: bool) {
        self.pages.clear();
        let address = self.address.clone();
        self.open(&address, false, false, canvas, window);
    }

    /// Carries out what scripts asked for: navigation, scrolling, focus.
    fn apply_js(&mut self) -> bool {
        let max = self.max_scroll();
        let Some(js) = &mut self.js else { return false };
        let mut changed = false;
        if let Some(y) = js.take_scroll_request() {
            self.scroll = y.clamp(0, max);
            changed = true;
        }
        if let Some(_focus) = js.take_focus_request() {
            changed = true;
        }
        changed
    }

    fn pending_navigation(&mut self) -> Option<js::Navigation> {
        self.js.as_mut().and_then(|js| js.take_navigation())
    }

    fn dispatch(&mut self, node: usize, kind: &str, init: &str) -> bool {
        self.js_due = Some(Instant::now());
        self.tell_js();
        let Some(js) = &mut self.js else { return true };
        js.with_page(&mut self.page, |js| js.dispatch(node, kind, init))
    }

    /// Acts on what timers and scripts did since the last look: a navigation they asked for, DOM
    /// changes that need a new layout, a scroll. Returns whether anything was redrawn.
    fn service(&mut self, canvas: &mut Canvas) -> bool {
        let mut changed = self.apply_js();
        if let Some(nav) = self.pending_navigation() {
            self.navigate(&nav.url, &nav.method, nav.body, true, false, canvas, true);
            return true;
        }
        if self.page.is_stale() {
            self.settle();
            changed = true;
        }
        if changed {
            self.present(canvas, true);
        }
        changed
    }

    fn next_timeout(&mut self) -> usize {
        self.stats_beat();
        if let Some(due) = self.js_due {
            let now = Instant::now();
            if now < due {
                return due.duration_since(now).as_millis().clamp(1, 500) as usize;
            }
        }
        self.tell_js();
        let next = match &mut self.js {
            Some(js) => js.with_page(&mut self.page, |js| js.tick()),
            None => None,
        };
        // With no timers pending, look again in a quarter second rather than on every event;
        // scripts that install a timer from an event set `js_due` themselves (see `dispatch`).
        let delay = next.map_or(250, |ms| ms.clamp(4, 500));
        self.js_due = Some(Instant::now() + Duration::from_millis(delay));
        delay as usize
    }

    fn after_edit(&mut self, node: usize) {
        self.dispatch(node, "input", "{}");
        self.dispatch(node, "change", "{}");
        self.settle();
    }

    fn submit(&mut self, form: usize, submitter: Option<usize>, canvas: &mut Canvas, window: bool) {
        if !self.dispatch(form, "submit", "{}") {
            self.settle();
            return;
        }
        let s = self.page.submission(form, submitter);
        self.navigate(&s.url, &s.method, s.body, true, true, canvas, window);
    }

    fn click(&mut self, x: i32, y: i32, canvas: &mut Canvas, window: bool) {
        self.interacted = true;
        let Some(node) = self.page.hit_test(x, y, self.scroll) else {
            self.page.set_focus(None);
            return;
        };
        let init = format!("{{clientX:{x},clientY:{y},button:0}}");
        let mut proceed = true;
        if self.js.is_some() {
            self.dispatch(node, "mousedown", &init);
            self.dispatch(node, "mouseup", &init);
            proceed = self.dispatch(node, "click", &init);
            self.apply_js();
            if let Some(nav) = self.pending_navigation() {
                self.navigate(&nav.url, &nav.method, nav.body, true, true, canvas, window);
                return;
            }
        }
        if !proceed {
            self.settle();
            return;
        }
        match self.page.default_action(node, x) {
            Action::Navigate(href) => {
                if let Some(anchor) = href.strip_prefix('#') {
                    if let Some(target) = self.page.dom().get_element_by_id(anchor).and_then(|n| self.page.rect_of(n)) {
                        self.scroll = target.1.clamp(0, self.max_scroll());
                    }
                } else if href.starts_with("javascript:") || href.starts_with("mailto:") {
                } else {
                    let resolved = url::resolve(&self.address, &href);
                    if resolved.starts_with("http") || resolved.starts_with("file") {
                        self.open(&resolved, true, true, canvas, window);
                    }
                }
            }
            Action::Submit { form, submitter } => self.submit(form, submitter, canvas, window),
            Action::Changed => self.after_edit(node),
            Action::OpenSelect(select) => {
                let options = self.page.dom().options(select);
                if let Some(cur) = self.page.dom().selected_option(select).and_then(|o| options.iter().position(|&x| x == o)) {
                    let next = options[(cur + 1) % options.len()];
                    self.page.dom_mut().select_option(select, next);
                    self.after_edit(select);
                }
            }
            Action::Focus(_) | Action::None => self.settle(),
        }
    }

    fn key(&mut self, key: u8, canvas: &mut Canvas, window: bool) {
        self.interacted = true;
        let focus = self.page.interaction().focus;
        let (name, code) = key_name(key);
        let text = if (32..127).contains(&key) { (key as char).to_string() } else { name.to_string() };
        let allowed = match focus.or(self.page.dom().find("body")) {
            Some(target) if self.js.is_some() => {
                let init = format!("{{key:{:?},code:{:?},keyCode:{code}}}", text, text);
                let ok = self.dispatch(target, "keydown", &init);
                self.dispatch(target, "keyup", &init);
                ok
            }
            _ => true,
        };
        if let Some(nav) = self.pending_navigation() {
            self.navigate(&nav.url, &nav.method, nav.body, true, true, canvas, window);
            return;
        }
        if !allowed {
            self.settle();
            return;
        }
        if focus.is_some() {
            let mapped = match key {
                b'\n' | b'\r' => Some(Key::Enter),
                8 | 127 => Some(Key::Backspace),
                9 => Some(Key::Tab),
                27 => Some(Key::Escape),
                1 => Some(Key::SelectAll),
                0x83 => Some(Key::Left),
                0x84 => Some(Key::Right),
                0x81 => Some(Key::Up),
                0x82 => Some(Key::Down),
                32..=126 => Some(Key::Char(key as char)),
                _ => None,
            };
            if let Some(k) = mapped {
                match self.page.key(k) {
                    Action::Changed => {
                        if let Some(node) = self.page.interaction().focus {
                            self.after_edit(node);
                        }
                    }
                    Action::Submit { form, submitter } => self.submit(form, submitter, canvas, window),
                    _ => self.settle(),
                }
                if !(matches!(k, Key::Up | Key::Down) && self.page.dom().tag(focus.unwrap_or(0)) != Some("textarea")) {
                    return;
                }
            }
        }
        match key {
            0x0c => {
                self.editing = true;
                self.input.clear();
            }
            0x12 => self.reload(canvas, window),
            0x81 => self.scroll_by(-48),
            0x82 => self.scroll_by(48),
            b' ' | b'f' => self.scroll_by(self.viewport() - 32),
            b'b' => self.scroll_by(-(self.viewport() - 32)),
            b'g' => self.scroll = 0,
            b'G' => self.scroll = self.max_scroll(),
            8 | 127 => self.back(canvas, window),
            _ => {}
        }
    }

    fn button(canvas: &mut Canvas, (x, w): (i32, i32), label: &str, enabled: bool) {
        canvas.fill_rect(x, 4, w, 22, if enabled { 0xff40_4d66 } else { 0xff25_2d3f });
        let text_w = label.chars().count() as i32 * 8;
        canvas.draw_text(x + (w - text_w) / 2, 7, label, 16, if enabled { 0xffff_ffff } else { 0xff5d_667a });
    }

    fn draw(&self, canvas: &mut Canvas) {
        canvas.fill(0xffffff);
        self.page.paint(canvas, 0, TOP, W as i32 - SCROLLBAR, self.viewport(), self.scroll, &self.net);
        canvas.fill_rect(0, 0, W as i32, TOP, 0xff1b_2230);
        Browser::button(canvas, BACK, "Back", !self.history.is_empty());
        Browser::button(canvas, FORWARD, "Fwd", !self.forward.is_empty());
        Browser::button(canvas, RELOAD, if self.loading { "Stop" } else { "Reload" }, true);
        let right = W as i32 - 8;
        canvas.fill_rect(FIELD_X, 4, right - FIELD_X, 22, 0xff0d_121b);
        let secure = self.address.starts_with("https://");
        let text_x = if secure { FIELD_X + 20 } else { FIELD_X + 6 };
        if secure {
            canvas.fill_rect(FIELD_X + 7, 14, 8, 7, 0xff4a_d68b);
            canvas.fill_rect(FIELD_X + 9, 10, 4, 4, 0xff4a_d68b);
            canvas.fill_rect(FIELD_X + 10, 11, 2, 3, 0xff0d_121b);
        }
        let shown = if self.editing { &self.input } else { &self.address };
        let room = ((right - text_x - STATUS_W - 40) / 8).max(8) as usize;
        let chars: Vec<char> = shown.chars().collect();
        let visible: String = if chars.len() > room { chars[chars.len() - room..].iter().collect() } else { shown.clone() };
        let width = canvas.draw_text(text_x, 7, &visible, 16, 0xffe6_edf7);
        if self.editing {
            canvas.fill_rect(text_x + width, 7, 2, 16, 0xffe6_edf7);
        }
        let status = STATUS.with(|s| s.borrow().clone());
        let note = if !status.is_empty() { status } else { self.page.title().to_string() };
        let note: String = note.chars().take((STATUS_W / 8) as usize).collect();
        let colour = if self.loading { 0xff4a_d68b } else { 0xff8a_93a5 };
        canvas.draw_text(right - 34 - note.chars().count() as i32 * 8, 7, &note, 16, colour);
        let track = self.viewport();
        canvas.fill_rect(W as i32 - SCROLLBAR, TOP, SCROLLBAR, track, 0xffee_eeee);
        let total = self.page.height().max(1);
        if total > track {
            let thumb = (track * track / total).max(16);
            let at = TOP + (track - thumb) * self.scroll / self.max_scroll().max(1);
            canvas.fill_rect(W as i32 - SCROLLBAR + 1, at, SCROLLBAR - 2, thumb, 0xff80_8a99);
        }
    }
}

fn main() {
    let pixels = unsafe { syscall(520, W, H, 0) };
    if pixels < 0 {
        eprintln!("tinyweb: cannot open a window ({pixels}); is the TinyOS desktop running?");
        std::process::exit(1);
    }
    PIXELS.store(pixels as usize, Ordering::Relaxed);
    let pixels = unsafe { std::slice::from_raw_parts_mut(pixels as *mut u32, W * H) };
    let mut canvas = Canvas { pixels, width: W, height: H };
    let mut net = Net { base: "about:start".to_string(), images: Images::new() };
    let mut page = Page::parse_with("about:start", START_PAGE, ParseOptions { scripting: true }, &mut net);
    install_fonts(&mut page);
    page.set_viewport_height(H as i32 - TOP);
    page.layout(W as i32 - SCROLLBAR, &mut net);
    let mut browser = Browser { address: "about:start".to_string(), html: String::new(), input: String::new(), editing: false, page, net, js: None, scroll: 0, interacted: false, history: Vec::new(), forward: Vec::new(), loading: false, pages: PageCache::new(), js_due: None, pointer_pending: None, hovered_at: Instant::now() - Duration::from_millis(100) };
    if let Some(target) = std::env::args().nth(1) {
        browser.open(&target, false, false, &mut canvas, true);
    }
    browser.present(&mut canvas, true);
    let mut event = [0u32; 4];
    loop {
        if QUIT.with(|q| q.get()) {
            break;
        }
        let mut timeout = browser.next_timeout();
        if browser.pointer_pending.is_some() {
            timeout = timeout.min(35);
        }
        browser.service(&mut canvas);
        if browser.process_pointer() {
            browser.settle();
            browser.present(&mut canvas, true);
        }
        if QUIT.with(|q| q.get()) {
            break;
        }
        let got = unsafe { syscall(522, event.as_mut_ptr() as usize, timeout, 0) };
        if got <= 0 {
            continue;
        }
        let (kind, x, y, value) = (event[0], event[1] as i32, event[2] as i32, event[3]);
        match kind {
            4 => break,
            1 => {
                let key = x as u8;
                if browser.editing {
                    match key {
                        b'\n' | b'\r' => {
                            let target = browser.input.trim().to_string();
                            browser.open(&target, true, true, &mut canvas, true);
                        }
                        8 | 127 => {
                            browser.input.pop();
                        }
                        27 => browser.editing = false,
                        32..=126 => browser.input.push(key as char),
                        _ => {}
                    }
                } else if key == b'q' && browser.page.interaction().focus.is_none() {
                    break;
                } else {
                    browser.key(key, &mut canvas, true);
                }
            }
            3 => match value {
                0x104 => browser.scroll_by(-72),
                0x105 => browser.scroll_by(72),
                0x101 => {
                    if y < TOP {
                        match toolbar_hit(x) {
                            Some(Tool::Back) => browser.back(&mut canvas, true),
                            Some(Tool::Forward) => browser.forward(&mut canvas, true),
                            Some(Tool::Stop) => ABORT.with(|a| a.set(true)),
                            Some(Tool::Reload) => browser.reload(&mut canvas, true),
                            Some(Tool::Field) | None => {
                                browser.editing = true;
                                browser.input = browser.address.clone();
                            }
                        }
                    } else {
                        browser.editing = false;
                        browser.click(x, y - TOP, &mut canvas, true);
                    }
                }
                _ => {}
            },
            2 => {
                if y >= TOP {
                    browser.pointer_pending = Some((x, y - TOP));
                }
                continue;
            }
            _ => continue,
        }
        if let Some(nav) = browser.pending_navigation() {
            browser.navigate(&nav.url, &nav.method, nav.body, true, false, &mut canvas, true);
        }
        browser.settle();
        browser.present(&mut canvas, true);
    }
    unsafe { syscall(523, 0, 0, 0) };
}
