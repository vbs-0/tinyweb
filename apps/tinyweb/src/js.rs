//! JavaScript for pages: quickjs runs the scripts, a small set of native functions (all named
//! `__x`) reaches into the tinyweb DOM by node id, and `prelude.js` builds `window`, `document`,
//! events, timers, `fetch` and friends on top of them. The engine crate stays free of `unsafe`
//! and of any JavaScript knowledge: the page is lent to the natives for the duration of each call.

use rquickjs::{Ctx, Function, Value};
use std::cell::{Cell, RefCell};
use std::time::Instant;
use tinyweb::dom::{NodeId, NodeKind};
use tinyweb::html::ParseOptions;
use tinyweb::Page;

thread_local! {
    static PAGE: Cell<*mut Page> = const { Cell::new(std::ptr::null_mut()) };
    static START: Instant = Instant::now();
    static NAVIGATION: RefCell<Option<Navigation>> = const { RefCell::new(None) };
    static FOCUS_REQUEST: Cell<Option<Option<NodeId>>> = const { Cell::new(None) };
    static SCROLL_REQUEST: Cell<Option<i32>> = const { Cell::new(None) };
    static SCROLL_Y: Cell<i32> = const { Cell::new(0) };
    static VIEWPORT: Cell<(i32, i32)> = const { Cell::new((960, 610)) };
    static FETCH: RefCell<Option<fn(&str, &str, Option<Vec<u8>>) -> Option<(u16, Vec<u8>, String)>>> = const { RefCell::new(None) };
    static GLUE: RefCell<Option<JobGlue>> = const { RefCell::new(None) };
    static COOKIES: RefCell<Option<fn(&str, Option<&str>) -> String>> = const { RefCell::new(None) };
    static LOGGED: RefCell<u32> = const { RefCell::new(0) };
}

/// Host network jobs for `fetch` and `XMLHttpRequest`: the guest starts them and the host does the
/// transfer on its own threads, so scripts never freeze the browser waiting for a response. The
/// functions are supplied by the embedder; `start` returns a job id (negative means it could not
/// start), `poll` reports 0 pending / 1 ready / negative failed, `finish` consumes a ready job and
/// `abort` discards one.
#[derive(Clone, Copy)]
pub struct JobGlue {
    pub start: fn(&str, &str, &str, Option<Vec<u8>>) -> i64,
    pub poll: fn(i64) -> i64,
    pub finish: fn(i64) -> Option<(u16, Vec<u8>, String, String)>,
    pub abort: fn(i64),
    pub head: fn(i64) -> (u16, String),
    pub read: fn(i64, usize) -> (Vec<u8>, bool),
    pub ws_open: fn(&str, &str) -> i64,
    pub ws_send: fn(i64, &[u8], bool) -> i64,
    pub ws_recv: fn(i64, &mut [u8]) -> i64,
    pub ws_close: fn(i64),
}

fn glue() -> JobGlue {
    GLUE.with(|g| *g.borrow()).expect("job glue installed")
}

/// Response bodies cross as base64 so binary downloads survive the trip through a UTF-8 string.
fn base64_encode(bytes: &[u8]) -> String {
    const C: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len() / 3 * 4 + 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0] as u32;
        let b = chunk.get(1).copied().unwrap_or(0) as u32;
        let d = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (a << 16) | (b << 8) | d;
        out.push(C[(n >> 18) as usize & 63] as char);
        out.push(C[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { C[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { C[n as usize & 63] as char } else { '=' });
    }
    out
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    if text.is_empty() {
        return Some(Vec::new());
    }
    let val = |c: u8| -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut acc = 0u32;
    let mut bits = 0u32;
    for &c in text.as_bytes() {
        if c == b'=' || c == 0x0d || c == 0x0a {
            continue;
        }
        acc = (acc << 6) | val(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// A navigation a script asked for.
pub struct Navigation {
    pub url: String,
    pub method: String,
    pub body: Option<Vec<u8>>,
}

fn page<'a>() -> &'a mut Page {
    let pointer = PAGE.with(|p| p.get());
    assert!(!pointer.is_null(), "a native ran outside Js::with_page");
    unsafe { &mut *pointer }
}

fn valid(id: i32) -> Option<NodeId> {
    (id >= 0 && (id as usize) < page().dom().nodes.len()).then_some(id as usize)
}

/// quickjs values arrive as `Rest<Value>`; these helpers mimic the lenient coercions scripts
/// relied on with the previous engine, so the prelude never has to care what it was handed.
fn num(v: &Value) -> f64 {
    if let Some(i) = v.as_int() {
        return i as f64;
    }
    if let Some(f) = v.as_float() {
        return f;
    }
    if let Some(b) = v.as_bool() {
        return if b { 1.0 } else { 0.0 };
    }
    if let Some(s) = v.as_string() {
        return s.to_string().ok().and_then(|t| t.trim().parse::<f64>().ok()).unwrap_or(0.0);
    }
    0.0
}

fn vstr(v: &Value) -> String {
    if let Some(s) = v.as_string() {
        return s.to_string().unwrap_or_default();
    }
    if let Some(i) = v.as_int() {
        return i.to_string();
    }
    if let Some(f) = v.as_float() {
        return if f == f.trunc() && f.abs() < 1e15 { format!("{}", f as i64) } else { format!("{f}") };
    }
    if let Some(b) = v.as_bool() {
        return if b { "true" } else { "false" }.to_string();
    }
    if v.is_null() {
        return "null".to_string();
    }
    String::new()
}

fn aid(a: &[Value], i: usize) -> i32 {
    a.get(i).map(num).unwrap_or(0.0) as i32
}

fn astr(a: &[Value], i: usize) -> String {
    a.get(i).map(vstr).unwrap_or_default()
}

fn abool(a: &[Value], i: usize) -> bool {
    match a.get(i) {
        Some(v) => v.as_bool().unwrap_or_else(|| num(v) != 0.0),
        None => false,
    }
}

/// Identity shim kept so the native bodies read uniformly: quickjs closures must return
/// plain rust types (a returned `Value` would borrow the callback context, which rust
/// closures cannot express), and the conversions happen inside rquickjs instead.
fn jval<T>(_c: &Ctx, v: T) -> T {
    v
}

fn ids(list: impl Iterator<Item = NodeId>) -> String {
    list.map(|n| n.to_string()).collect::<Vec<_>>().join(",")
}

fn maybe(id: Option<NodeId>) -> i32 {
    id.map_or(-1, |n| n as i32)
}

fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

macro_rules! native {
    ($ctx:expr, $name:literal, $len:expr, |$a:ident, $c:ident| $body:expr) => {{
        let f = Function::new($ctx.clone(), move |$c: Ctx, rest: rquickjs::function::Rest<Value>| {
            let $a: &[Value] = &rest.0;
            $body
        })
        .expect("register native");
        $ctx.globals().set($name, f).expect("register native");
        let _ = $len;
    }};
}

pub struct Js {
    // The context borrows the runtime, so it must be dropped first: rust drops fields in
    // declaration order, making the reversed order here a use-after-free at page teardown.
    context: rquickjs::Context,
    runtime: rquickjs::Runtime,
}

fn pump(ctx: &Ctx) {
    // The queue is never allowed to starve the event loop: microtasks that re-enqueue
    // themselves (or spin awaiting a timer) would otherwise block timers, fetches and
    // input forever. Browsers interleave microtasks with event-loop turns; so do we.
    for _ in 0..512 {
        if !ctx.execute_pending_job() {
            return;
        }
    }
}

/// quickjs exceptions carry the interesting part in the caught value, not the error kind.
/// Error objects read as blank strings, so their message and stack are extracted directly.
fn error_text(ctx: &Ctx, error: &rquickjs::Error) -> String {
    if matches!(error, rquickjs::Error::Exception) {
        let caught = ctx.catch();
        if let Some(obj) = caught.as_object() {
            let message = obj.get::<_, String>("message").unwrap_or_default();
            let stack = obj.get::<_, String>("stack").unwrap_or_default();
            if !message.is_empty() || !stack.is_empty() {
                return if stack.contains(&message) { stack } else { format!("{message}
{stack}") };
            }
        }
        return vstr(&caught);
    }
    format!("{error}")
}

impl Js {
    pub fn new(fetch: fn(&str, &str, Option<Vec<u8>>) -> Option<(u16, Vec<u8>, String)>, cookies: fn(&str, Option<&str>) -> String, jobs: JobGlue) -> Js {
        FETCH.with(|f| *f.borrow_mut() = Some(fetch));
        GLUE.with(|g| *g.borrow_mut() = Some(jobs));
        COOKIES.with(|c| *c.borrow_mut() = Some(cookies));
        let runtime = rquickjs::Runtime::new().expect("quickjs runtime");
        runtime.set_max_stack_size(4 * 1024 * 1024);
        let context = rquickjs::Context::full(&runtime).expect("quickjs context");
        context.with(|ctx| install(&ctx));
        Js { context, runtime }
    }

    /// Lends `page` to the natives while `body` runs.
    pub fn with_page<R>(&mut self, page: &mut Page, body: impl FnOnce(&mut Js) -> R) -> R {
        let previous = PAGE.with(|p| p.replace(page as *mut Page));
        let result = body(self);
        PAGE.with(|p| p.set(previous));
        result
    }

    pub fn set_viewport(&mut self, width: i32, height: i32, scroll: i32) {
        VIEWPORT.with(|v| v.set((width, height)));
        SCROLL_Y.with(|s| s.set(scroll));
    }

    /// Runs script text; errors go to the console.
    pub fn run(&mut self, source: &str, what: &str) {
        self.context.with(|ctx| {
            if let Err(error) = ctx.eval::<Value, Vec<u8>>(source.as_bytes().to_vec()) {
                println!("js: {what}: {}", error_text(&ctx, &error));
            }
            pump(&ctx);
        });
    }

    /// Evaluates an expression and returns its value as text.
    pub fn eval_text(&mut self, source: &str) -> Option<String> {
        self.context.with(|ctx| {
            let value = ctx.eval::<Value, Vec<u8>>(source.as_bytes().to_vec()).ok()?;
            pump(&ctx);
            Some(vstr(&value))
        })
    }

    /// Dispatches a DOM event; returns false if a listener called `preventDefault`.
    pub fn dispatch(&mut self, node: NodeId, kind: &str, init: &str) -> bool {
        self.eval_text(&format!("__dispatchNative({node}, {}, {init})", json_escape(kind))).as_deref() != Some("false")
    }

    /// Runs due timers; returns milliseconds until the next one, if any.
    pub fn tick(&mut self) -> Option<u64> {
        let text = self.eval_text("__tick()")?;
        text.parse::<f64>().ok().filter(|&n| n >= 0.0).map(|n| n as u64)
    }

    pub fn take_navigation(&mut self) -> Option<Navigation> {
        NAVIGATION.with(|n| n.borrow_mut().take())
    }

    pub fn take_focus_request(&mut self) -> Option<Option<NodeId>> {
        FOCUS_REQUEST.with(|f| f.take())
    }

    pub fn take_scroll_request(&mut self) -> Option<i32> {
        SCROLL_REQUEST.with(|s| s.take())
    }

    /// Runs the page's scripts in document order, then fires `DOMContentLoaded` and `load`.
    pub fn run_page(&mut self, page: &mut Page) {
        let scripts: Vec<NodeId> = page.dom().descendants(tinyweb::dom::ROOT).into_iter().filter(|&n| page.dom().tag(n) == Some("script")).collect();
        self.with_page(page, |js| {
            js.context.with(|ctx| {
                if let Err(error) = ctx.eval::<Value, Vec<u8>>(include_str!("prelude.js").as_bytes().to_vec()) {
                    println!("js: prelude failed: {}", error_text(&ctx, &error));
                }
                pump(&ctx);
            });
            js.run("__resetDocument()", "init");
            for script in scripts {
                let (kind, src, text, deferred) = {
                    let page = self::page();
                    let dom = page.dom();
                    (
                        dom.attr(script, "type").unwrap_or("").trim().to_ascii_lowercase(),
                        dom.attr(script, "src").map(str::to_string),
                        dom.text_content(script),
                        dom.has_attr(script, "defer") || dom.has_attr(script, "async"),
                    )
                };
                let _ = deferred;
                if !(kind.is_empty() || kind == "text/javascript" || kind == "application/javascript" || kind == "text/ecmascript" || kind == "module") {
                    continue;
                }
                let code = match src {
                    Some(src) => {
                        let address = tinyweb::url::resolve(self::page().base(), &src);
                        let fetch = FETCH.with(|f| *f.borrow()).expect("fetch installed");
                        match fetch("GET", &address, None) {
                            Some((200..=299, body, _)) => String::from_utf8_lossy(&body).into_owned(),
                            _ => {
                                println!("js: cannot load {address}");
                                continue;
                            }
                        }
                    }
                    None => text,
                };
                let code = if kind == "module" { module_to_classic(&code) } else { code };
                js.run(&format!("__currentScript = {script};"), "script");
                js.run(&code, "script");
                js.run("__currentScript = -1;", "script");
            }
            js.run("__fireLoad()", "load");
        });
    }
}

/// Bundles shipped as `type="module"` are usually self-contained: no static imports, at most a
/// trailing export list, plus `import.meta` references and dynamic `import()` calls. With no
/// module loader here they run as classic scripts after rewriting the module-only syntax -
/// imperfect for hand-written modules but right for the minified bundles sites actually ship.
fn module_to_classic(code: &str) -> String {
    let code = code.replace("import.meta", "__importmeta").replace("import(", "__dynimport(");
    let mut out = String::with_capacity(code.len());
    let mut rest = code.as_str();
    while let Some(i) = rest.find("export") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 6..];
        let mut consumed = None;
        if after.starts_with('{') {
            // `export{names};` - a dead list in an entry chunk, dropped whole.
            if let Some(end) = after.find('}') {
                let mut skip = end + 1;
                if after[skip..].starts_with(';') {
                    skip += 1;
                }
                consumed = Some(skip);
            }
        } else {
            for prefix in [" default ", " const ", " let ", " var ", " function ", " class ", " async "] {
                if after.starts_with(prefix) {
                    // Drop only the keyword; the declaration survives on its own.
                    consumed = Some(1);
                    break;
                }
            }
        }
        match consumed {
            Some(n) => rest = &after[n..],
            None => {
                // Not an export at all - the word inside ordinary code.
                out.push_str("export");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn install(ctx: &Ctx) {
    native!(ctx, "__type", 1, |a, c| {
        let id = aid(a, 0);
        Ok::<_, rquickjs::Error>(jval(&c, match valid(id).map(|n| &page().dom().nodes[n].kind) {
            Some(NodeKind::Element { .. }) => 1,
            Some(NodeKind::Text(_)) => 3,
            Some(NodeKind::Comment(_)) => 8,
            Some(NodeKind::Document) => 9,
            Some(NodeKind::Fragment) => 11,
            None => 0,
        }))
    });
    native!(ctx, "__tag", 1, |a, c| {
        let id = aid(a, 0);
        Ok::<_, rquickjs::Error>(jval(&c, valid(id).and_then(|n| page().dom().tag(n)).unwrap_or("")))
    });
    native!(ctx, "__parent", 1, |a, c| {
        let id = aid(a, 0);
        Ok::<_, rquickjs::Error>(maybe(valid(id).and_then(|n| page().dom().nodes[n].parent)))
    });
    native!(ctx, "__children", 1, |a, c| {
        let id = aid(a, 0);
        Ok::<_, rquickjs::Error>(match valid(id) {
            Some(n) => ids(page().dom().nodes[n].children.iter().copied()),
            None => String::new(),
        })
    });
    native!(ctx, "__attr", 2, |a, c| {
        let (id, name) = (aid(a, 0), astr(a, 1));
        Ok::<_, rquickjs::Error>(valid(id).and_then(|n| page().dom().attr(n, &name.to_ascii_lowercase())).map(|v| v.to_string()))
    });
    native!(ctx, "__setattr", 3, |a, c| {
        let (id, name, value) = (aid(a, 0), astr(a, 1), astr(a, 2));
        if let Some(n) = valid(id) {
            page().dom_mut().set_attr(n, &name, &value);
        }
        Ok::<_, rquickjs::Error>(())
    });
    native!(ctx, "__rmattr", 2, |a, c| {
        let (id, name) = (aid(a, 0), astr(a, 1));
        if let Some(n) = valid(id) {
            page().dom_mut().remove_attr(n, &name);
        }
        Ok::<_, rquickjs::Error>(())
    });
    native!(ctx, "__attrs", 1, |a, c| {
        let id = aid(a, 0);
        let text = valid(id).map(|n| page().dom().attrs(n).iter().map(|(k, v)| format!("{k}\u{1}{v}")).collect::<Vec<_>>().join("\u{2}")).unwrap_or_default();
        Ok::<_, rquickjs::Error>(jval(&c, text))
    });
    native!(ctx, "__data", 1, |a, c| {
        let id = aid(a, 0);
        Ok::<_, rquickjs::Error>(jval(&c, match valid(id).map(|n| &page().dom().nodes[n].kind) {
            Some(NodeKind::Text(t)) | Some(NodeKind::Comment(t)) => t.clone(),
            _ => String::new(),
        }))
    });
    native!(ctx, "__text", 1, |a, c| {
        let id = aid(a, 0);
        Ok::<_, rquickjs::Error>(jval(&c, valid(id).map(|n| page().dom().text_content(n)).unwrap_or_default()))
    });
    native!(ctx, "__settext", 2, |a, c| {
        let (id, text) = (aid(a, 0), astr(a, 1));
        if let Some(n) = valid(id) {
            page().dom_mut().set_text_content(n, &text);
        }
        Ok::<_, rquickjs::Error>(())
    });
    native!(ctx, "__create", 1, |a, c| {
        let tag = astr(a, 0);
        Ok::<_, rquickjs::Error>(jval(&c, page().dom_mut().create_element(&tag) as i32))
    });
    native!(ctx, "__createtext", 1, |a, c| {
        let text = astr(a, 0);
        Ok::<_, rquickjs::Error>(jval(&c, page().dom_mut().create_text(&text) as i32))
    });
    native!(ctx, "__createcomment", 1, |a, c| {
        let text = astr(a, 0);
        Ok::<_, rquickjs::Error>(jval(&c, page().dom_mut().create(NodeKind::Comment(text)) as i32))
    });
    native!(ctx, "__createfrag", 0, |_a, c| Ok::<_, rquickjs::Error>(jval(&c, page().dom_mut().create(NodeKind::Fragment) as i32)));
    native!(ctx, "__append", 2, |a, c| {
        let (p, ch) = (aid(a, 0), aid(a, 1));
        Ok::<_, rquickjs::Error>(jval(&c, match (valid(p), valid(ch)) {
            (Some(p), Some(ch)) => page().dom_mut().append_child(p, ch).is_ok(),
            _ => false,
        }))
    });
    native!(ctx, "__insert", 3, |a, c| {
        let (p, ch, r) = (aid(a, 0), aid(a, 1), aid(a, 2));
        Ok::<_, rquickjs::Error>(jval(&c, match (valid(p), valid(ch)) {
            (Some(p), Some(ch)) => page().dom_mut().insert_before(p, ch, valid(r)).is_ok(),
            _ => false,
        }))
    });
    native!(ctx, "__remove", 1, |a, c| {
        let id = aid(a, 0);
        if let Some(n) = valid(id) {
            page().dom_mut().remove_child(n);
        }
        Ok::<_, rquickjs::Error>(())
    });
    native!(ctx, "__replace", 3, |a, c| {
        let (p, n, o) = (aid(a, 0), aid(a, 1), aid(a, 2));
        Ok::<_, rquickjs::Error>(jval(&c, match (valid(p), valid(n), valid(o)) {
            (Some(p), Some(n), Some(o)) => page().dom_mut().replace_child(p, n, o).is_ok(),
            _ => false,
        }))
    });
    native!(ctx, "__clone", 2, |a, c| {
        let (id, deep) = (aid(a, 0), abool(a, 1));
        Ok::<_, rquickjs::Error>(maybe(valid(id).map(|n| page().dom_mut().clone_node(n, deep))))
    });
    native!(ctx, "__html", 1, |a, c| {
        let id = aid(a, 0);
        Ok::<_, rquickjs::Error>(jval(&c, valid(id).map(|n| page().dom().inner_html(n)).unwrap_or_default()))
    });
    native!(ctx, "__outer", 1, |a, c| {
        let id = aid(a, 0);
        Ok::<_, rquickjs::Error>(jval(&c, valid(id).map(|n| page().dom().outer_html(n)).unwrap_or_default()))
    });
    native!(ctx, "__sethtml", 2, |a, c| {
        let (id, html) = (aid(a, 0), astr(a, 1));
        if let Some(n) = valid(id) {
            let options = page().parse_options();
            page().dom_mut().set_inner_html(n, &html, &options);
        }
        Ok::<_, rquickjs::Error>(())
    });
    native!(ctx, "__adjacent", 3, |a, c| {
        let (id, position, html) = (aid(a, 0), astr(a, 1), astr(a, 2));
        if let Some(n) = valid(id) {
            let options: ParseOptions = page().parse_options();
            let _ = page().dom_mut().insert_adjacent_html(n, &position, &html, &options);
        }
        Ok::<_, rquickjs::Error>(())
    });
    native!(ctx, "__qs", 3, |a, c| {
        let (root, sel, all) = (aid(a, 0), astr(a, 1), abool(a, 2));
        let Some(root) = valid(root) else { return Ok::<_, rquickjs::Error>(String::new()) };
        let cx = tinyweb::css::MatchCx::default();
        let found = if all {
            tinyweb::css::query_selector_all(page().dom(), root, &sel, &cx)
        } else {
            tinyweb::css::query_selector(page().dom(), root, &sel, &cx).into_iter().collect()
        };
        Ok::<_, rquickjs::Error>(ids(found.into_iter()))
    });
    native!(ctx, "__matches", 2, |a, c| {
        let (id, sel) = (aid(a, 0), astr(a, 1));
        let cx = tinyweb::css::MatchCx::default();
        Ok::<_, rquickjs::Error>(jval(&c, valid(id).is_some_and(|n| tinyweb::css::closest(page().dom(), n, &sel, &cx) == Some(n))))
    });
    native!(ctx, "__closest", 2, |a, c| {
        let (id, sel) = (aid(a, 0), astr(a, 1));
        let cx = tinyweb::css::MatchCx::default();
        Ok::<_, rquickjs::Error>(maybe(valid(id).and_then(|n| tinyweb::css::closest(page().dom(), n, &sel, &cx))))
    });
    native!(ctx, "__byid", 1, |a, c| {
        let id = astr(a, 0);
        Ok::<_, rquickjs::Error>(maybe(page().dom().get_element_by_id(&id)))
    });
    native!(ctx, "__bytag", 2, |a, c| {
        let (root, tag) = (aid(a, 0), astr(a, 1));
        Ok::<_, rquickjs::Error>(match valid(root) {
            Some(r) => ids(page().dom().elements_by_tag(r, &tag).into_iter()),
            None => String::new(),
        })
    });
    native!(ctx, "__byclass", 2, |a, c| {
        let (root, classes) = (aid(a, 0), astr(a, 1));
        Ok::<_, rquickjs::Error>(match valid(root) {
            Some(r) => ids(page().dom().elements_by_class(r, &classes).into_iter()),
            None => String::new(),
        })
    });
    native!(ctx, "__find", 1, |a, c| {
        let tag = astr(a, 0);
        Ok::<_, rquickjs::Error>(maybe(page().dom().find(&tag)))
    });
    native!(ctx, "__value", 1, |a, c| {
        let id = aid(a, 0);
        Ok::<_, rquickjs::Error>(jval(&c, valid(id).map(|n| page().dom().value(n)).unwrap_or_default()))
    });
    native!(ctx, "__setvalue", 2, |a, c| {
        let (id, value) = (aid(a, 0), astr(a, 1));
        if let Some(n) = valid(id) {
            page().dom_mut().set_value(n, &value);
        }
        Ok::<_, rquickjs::Error>(())
    });
    native!(ctx, "__checked", 1, |a, c| {
        let id = aid(a, 0);
        Ok::<_, rquickjs::Error>(jval(&c, valid(id).is_some_and(|n| page().dom().checked(n))))
    });
    native!(ctx, "__setchecked", 2, |a, c| {
        let (id, on) = (aid(a, 0), abool(a, 1));
        if let Some(n) = valid(id) {
            page().dom_mut().set_checked(n, on);
        }
        Ok::<_, rquickjs::Error>(())
    });
    native!(ctx, "__rect", 1, |a, c| {
        let id = aid(a, 0);
        Ok::<_, rquickjs::Error>(jval(&c, valid(id).and_then(|n| page().rect_of(n)).map(|(x, y, w, h)| format!("{x},{y},{w},{h}")).unwrap_or_default()))
    });
    native!(ctx, "__computed", 2, |a, c| {
        let (id, prop) = (aid(a, 0), astr(a, 1));
        let Some(n) = valid(id) else { return Ok::<_, rquickjs::Error>(String::new()) };
        let s = page().style(n);
        let color = |c: u32| format!("rgb({}, {}, {})", (c >> 16) & 255, (c >> 8) & 255, c & 255);
        Ok::<_, rquickjs::Error>(jval(&c, match prop.as_str() {
            "display" => format!("{:?}", s.display).to_ascii_lowercase().replace("inlineblock", "inline-block").replace("listitem", "list-item"),
            "visibility" => (if s.visible { "visible" } else { "hidden" }).to_string(),
            "color" => color(s.color),
            "background-color" => color(s.background),
            "font-size" => format!("{}px", s.font_size),
            "position" => format!("{:?}", s.position).to_ascii_lowercase(),
            "opacity" => format!("{}", s.opacity as f32 / 255.0),
            "font-weight" => (if s.bold { "700" } else { "400" }).to_string(),
            "width" | "height" => page().rect_of(n).map(|(_, _, w, h)| format!("{}px", if prop == "width" { w } else { h })).unwrap_or_else(|| "auto".to_string()),
            _ => String::new(),
        }))
    });
    native!(ctx, "__focus", 1, |a, c| {
        let id = aid(a, 0);
        if let Some(n) = valid(id) {
            page().set_focus(Some(n));
            FOCUS_REQUEST.with(|f| f.set(Some(Some(n))));
        }
        Ok::<_, rquickjs::Error>(())
    });
    native!(ctx, "__blur", 0, |_a, c| {
        page().set_focus(None);
        FOCUS_REQUEST.with(|f| f.set(Some(None)));
        Ok::<_, rquickjs::Error>(())
    });
    native!(ctx, "__active", 0, |_a, c| Ok::<_, rquickjs::Error>(maybe(page().interaction().focus)));
    native!(ctx, "__template", 1, |a, c| {
        let id = aid(a, 0);
        Ok::<_, rquickjs::Error>(maybe(valid(id).and_then(|n| page().dom().template_content(n))))
    });
    native!(ctx, "__now", 0, |_a, c| Ok::<_, rquickjs::Error>(jval(&c, START.with(|s| s.elapsed().as_secs_f64() * 1000.0))));
    native!(ctx, "__log", 2, |a, c| {
        let (level, message) = (astr(a, 0), astr(a, 1));
        // A page whose script throws on every animation frame would otherwise print thousands of
        // lines into the terminal behind the window. The first few are useful; the rest are noise.
        LOGGED.with(|count| {
            let mut count = count.borrow_mut();
            *count += 1;
            if *count <= 6 {
                println!("js {level}: {message}");
            } else if *count == 7 {
                println!("js: further messages from this page are suppressed");
            }
        });
        Ok::<_, rquickjs::Error>(())
    });
    native!(ctx, "__cookie", 1, |a, c| {
        let set = astr(a, 0);
        let hook = COOKIES.with(|h| *h.borrow()).expect("cookies installed");
        Ok::<_, rquickjs::Error>(jval(&c, hook(page().base(), if set.is_empty() { None } else { Some(set.as_str()) })))
    });
    native!(ctx, "__base", 0, |_a, c| Ok::<_, rquickjs::Error>(jval(&c, page().base())));
    native!(ctx, "__title", 0, |_a, c| Ok::<_, rquickjs::Error>(jval(&c, page().title())));
    native!(ctx, "__viewport", 0, |_a, c| {
        let (w, h) = VIEWPORT.with(|v| v.get());
        Ok::<_, rquickjs::Error>(jval(&c, format!("{w},{h},{}", SCROLL_Y.with(|s| s.get()))))
    });
    native!(ctx, "__scrollto", 1, |a, c| {
        SCROLL_REQUEST.with(|s| s.set(Some(aid(a, 0))));
        Ok::<_, rquickjs::Error>(())
    });
    native!(ctx, "__navigate", 1, |a, c| {
        let url = astr(a, 0);
        let target = tinyweb::url::resolve(page().base(), &url);
        NAVIGATION.with(|n| *n.borrow_mut() = Some(Navigation { url: target, method: "GET".into(), body: None }));
        Ok::<_, rquickjs::Error>(())
    });
    native!(ctx, "__submit", 1, |a, c| {
        let id = aid(a, 0);
        if let Some(form) = valid(id) {
            let s = page().submission(form, None);
            NAVIGATION.with(|n| *n.borrow_mut() = Some(Navigation { url: s.url, method: s.method, body: s.body }));
        }
        Ok::<_, rquickjs::Error>(())
    });
    native!(ctx, "__fetch", 4, |a, c| {
        let (method, url, _headers, body) = (astr(a, 0), astr(a, 1), astr(a, 2), astr(a, 3));
        let address = tinyweb::url::resolve(page().base(), &url);
        let fetch = FETCH.with(|f| *f.borrow()).expect("fetch installed");
        let payload = if body.is_empty() { None } else { Some(body.into_bytes()) };
        Ok::<_, rquickjs::Error>(jval(&c, match fetch(&method, &address, payload) {
            Some((status, bytes, content_type)) => format!(
                "{{\"status\":{status},\"url\":{},\"type\":{},\"body\":{}}}",
                json_escape(&address),
                json_escape(&content_type),
                json_escape(&String::from_utf8_lossy(&bytes))
            ),
            None => "{\"status\":0,\"url\":\"\",\"type\":\"\",\"body\":\"\"}".to_string(),
        }))
    });
    native!(ctx, "__fstart", 4, |a, c| {
        let (method, url, headers, body64) = (astr(a, 0), astr(a, 1), astr(a, 2), astr(a, 3));
        let address = tinyweb::url::resolve(page().base(), &url);
        let body = if body64.is_empty() { None } else { base64_decode(&body64) };
        Ok::<_, rquickjs::Error>(jval(&c, (glue().start)(&method, &address, &headers, body) as i32))
    });
    native!(ctx, "__fpoll", 1, |a, c| {
        Ok::<_, rquickjs::Error>(jval(&c, (glue().poll)(aid(a, 0) as i64) as i32))
    });
    native!(ctx, "__ffinish", 1, |a, c| {
        let id = aid(a, 0) as i64;
        Ok::<_, rquickjs::Error>(jval(&c, match (glue().finish)(id) {
            Some((status, bytes, content_type, url)) => format!(
                "{{\"status\":{status},\"url\":{},\"type\":{},\"body\":{}}}",
                json_escape(&url),
                json_escape(&content_type),
                json_escape(&base64_encode(&bytes))
            ),
            None => "{\"status\":0,\"url\":\"\",\"type\":\"\",\"body\":\"\"}".to_string(),
        }))
    });
    native!(ctx, "__fabort", 1, |a, c| {
        (glue().abort)(aid(a, 0) as i64);
        Ok::<_, rquickjs::Error>(())
    });
    native!(ctx, "__fhead", 1, |a, c| {
        let (status, kind) = (glue().head)(aid(a, 0) as i64);
        Ok::<_, rquickjs::Error>(jval(&c, format!("{{\"status\":{status},\"type\":{}}}", json_escape(&kind))))
    });
    native!(ctx, "__fread", 2, |a, c| {
        let (id, max) = (aid(a, 0) as i64, aid(a, 1).max(0) as usize);
        let (chunk, done) = (glue().read)(id, max.min(256 * 1024));
        Ok::<_, rquickjs::Error>(jval(&c, format!("{{\"chunk\":{},\"done\":{done}}}", json_escape(&base64_encode(&chunk)))))
    });
    native!(ctx, "__wsopen", 2, |a, c| {
        let (url, protocols) = (astr(a, 0), astr(a, 1));
        Ok::<_, rquickjs::Error>(jval(&c, (glue().ws_open)(&url, &protocols) as i32))
    });
    native!(ctx, "__wssend", 3, |a, c| {
        let id = aid(a, 0) as i64;
        let payload = base64_decode(&astr(a, 1)).unwrap_or_default();
        let text = aid(a, 2) != 0;
        Ok::<_, rquickjs::Error>(jval(&c, (glue().ws_send)(id, &payload, text) as i32))
    });
    native!(ctx, "__wsrecv", 2, |a, c| {
        let (id, max) = (aid(a, 0) as i64, aid(a, 1).max(0) as usize);
        let mut buf = vec![0u8; max.min(256 * 1024).max(4096)];
        let raw = (glue().ws_recv)(id, &mut buf);
        if raw < 0 {
            return Ok::<_, rquickjs::Error>(jval(&c, format!("{{\"err\":{raw}}}")));
        }
        let count = (raw & 0xFFFF_FFFF) as usize;
        let text = (raw >> 32) & 1;
        let fin = (raw >> 33) & 1;
        let state = (raw >> 34) & 3;
        buf.truncate(count);
        Ok::<_, rquickjs::Error>(jval(&c, format!(
            "{{\"n\":{count},\"text\":{text},\"fin\":{fin},\"state\":{state},\"chunk\":{}}}",
            json_escape(&base64_encode(&buf))
        )))
    });
    native!(ctx, "__wsclose", 1, |a, c| {
        (glue().ws_close)(aid(a, 0) as i64);
        Ok::<_, rquickjs::Error>(())
    });
}
