# tinyweb architecture and roadmap

The goal: the lightest browser engine that still renders real websites, in safe Rust, `no_std`,
no Chromium code anywhere. The weight class is Servo, Ladybird, Ultralight and WPE WebKit — but
each of those is millions of lines. tinyweb stays small by choosing designs that are simple
*and* fast, and by treating every dependency as a liability.

This document maps the full surface of a browser engine, the bottleneck in each area, and the
design chosen to attack it. It is the plan of record; update it as the implementation lands.

## The pipeline and where the time goes

```
bytes → HTML parse → DOM → style → layout → display list → raster → composite → screen
```

A browser is slow in four places: parsing big documents, restyling after changes, layout,
and rasterization. Everything below is organized around those four, plus the two correctness
chasms (CSS layout completeness, JavaScript).

## 1. Networking

**Now (done):** `net.rs` is a no_std HTTP/1.1 client behind `Transport`/`Stream` traits the embedder
implements: keep-alive pooling with one retry on a stale connection, chunked bodies, gzip and deflate
(size capped), redirects with the correct method rules (301/302/303 become GET, 307/308 keep the
body), and a cookie jar with domain, path, `Max-Age`/`Expires`, `Secure` and `HttpOnly` rules. The
TinyOS app drives it over the kernel's TCP sockets for `http://`; `https://` still goes through the
kernel's host-TLS fetch (GET only) because the emulator has no raw TLS stream yet. Not done: brotli,
HTTP/2, a nonblocking event loop (fetches block the window while they run).

**Design:** a small `no_std` HTTP/1.1 client inside the crate behind a stream trait the embedder
implements (so TLS stays outside). Keep-alive with a tiny connection pool, gzip/deflate/br
content-encoding (inflate already ships for PNG), proper redirect and content-type handling,
and a cookie jar with correct domain/path rules — cookies are what make modern sites log in,
not JavaScript cleverness. Fetch orchestration becomes concurrent-but-single-threaded: an event
loop with nonblocking reads, which is also exactly what JavaScript timers/promises will need later.
One event loop design now serves both.

**Bottleneck to avoid:** per-request allocation churn; the response buffer should be reused.

## 2. HTML parser and DOM

**Now:** a forgiving tokenizer/tree builder covers the common cases; the DOM is an arena of
nodes in one `Vec` — cache-friendly, no reference counting, no cycles to leak.

**Design:** keep the arena DOM (it is the right call — Ladybird uses GC, Servo uses reference
counting; both pay for it). Grow spec coverage: `<table>` foster parenting, `<template>`, the
full entities table, encoding sniffing (most of the world is UTF-8; legacy encodings via a small
mapping table, not the full WHATWG encoding crate). DOM mutation methods with stable node ids
are the precondition for JavaScript: insertion/removal invalidates style and layout
incrementally rather than re-parsing.

**Bottleneck (fixed):** layout atoms and text display items are now `(NodeId, byte range)` pairs
into the DOM text, resolved only when paint needs the characters; generated labels use a
layout-owned text arena. The next DOM scaling cliff is style resolution, not text copying.

## 3. CSS parser and style resolution

**Now (done):** a rule index (id, class and tag buckets) keeps matching near O(nodes), and hover
restyle is scoped: the index records which compounds read hover/active/focus, so pointer movement
only recomputes the ancestors that can match plus the highest matching subtree instead of every
node (15 ms -> 0.09 ms on a 1200-row test page). Computed
styles are `Rc`-shared (a node with no matching rule reuses its parent's inherited style); custom
properties with `var()`, `calc()`/`min()`/`max()`/`clamp()`, `:not`, `:is`/`:where`, `:nth-*`,
`:checked`/`:disabled`, `:hover`/`:focus` (restyled only when the sheets use them), `::before` and
`::after` with `content`, `@media` (range syntax, `and`/`or`/`not`), `@supports`, `@import`, `@layer`
flattening, shorthand and logical properties. Style invalidation after a DOM mutation restyles only
the touched subtrees. Not done: `@keyframes` end states, `@container`, counters, `::first-line`.

**Design:** rule indexing (id/class buckets) so style resolution is not O(rules × nodes) —
this is the first scaling cliff on real pages. Computed-style sharing: most nodes share most
values; a small interned style struct beats the current full copy per node. Then cascade
completeness: `!important` layering, inheritance of the remaining properties, `var()` maybe
(deferred — it infects everything with substitution order).

## 4. Layout

**Now (done):** a transient box tree (anonymous blocks, table fix-ups, generated content, list
markers, blockified items) feeds block flow with margin collapsing, floats and `clear`, BFC roots
beside floats, `position` relative/absolute/fixed with `z-index` layers, inline layout on real
baselines with inline-box backgrounds across line breaks, inline-block, flexbox (wrap, grow/shrink,
`order`, gaps, alignment, auto margins), grid (`fr`, `minmax`, `repeat`, auto-fill, areas, spans,
auto-placement), tables with `rowspan`/`colspan`, vertical alignment and collapsed borders, overflow
clipping, `box-sizing`, min/max sizes. Measuring uses memoised dry runs so nested flex does not go
exponential. Not done: `position: sticky` (acts as relative), multi-column, CSS transforms beyond
`translate`, subtree layout caching (a refresh re-lays the whole page out).

**Design, in order:**
1. **Baseline-correct inline layout with real font metrics** (in progress) — everything else
   measures wrong until text measures right.
2. **Floats** — 90s-web and Wikipedia need them; small state machine addition to inline layout.
3. **`position` relative/absolute/fixed** — a second positioning pass over the layout tree;
   enables sticky headers, modals, dropdowns.
4. **Flexbox** — the modern workhorse; implement as a distinct layout algorithm over the same
   box tree. Grid last (biggest spec, least incremental benefit for content sites).

**Bottleneck:** whole-page relayout on every change. Layout must become incremental: dirty bits
per subtree, relayout only what a resize/mutation invalidates. The display list is already flat
and cache-friendly — keep it that way; do not introduce a persistent render tree with pointers.

## 5. Rasterization and compositing

**Now:** software raster into the framebuffer; correct, simple, single-threaded. Visible pages
rasterize into 256 px content-hashed tiles held in a bounded LRU cache, so scrolling is a blit.
Hashes are computed once when layout builds the display list; the GPU seam is `TileRef::Cpu|Gpu`
with no GPU backend behind it.

**Design:** the performance hierarchy, cheapest first:
- **Don't repaint what didn't change.** Dirty rectangles for input feedback; the tile cache covers
  scrolling (scroll becomes a blit, not a repaint — the single biggest perceived-speed win).
- **Don't raster what isn't visible.** The display list is already culled; only visible tiles are
  rasterized.
- **Make the hot loops vectorizable.** Alpha-blended blits and scaled image copies in
  SIMD-friendly form (x86_64 SSE2 is baseline; AVX2 behind runtime detection). Glyph coverage
  cache so text rasterizes once per glyph per size, not per frame.
- **GPU when hardware exists.** TinyOS has no GPU drivers yet; when it does, the tile cache
  maps directly onto textures. Design the tile interface so a GPU compositor can replace the
  blitter without touching layout or paint. Do not write GPU abstractions before then — YAGNI.

Assembly is not the answer here: rasterization is memory-bound, and Rust emits the same vector
code as C when loops are shaped right. Profile-driven, always.

## 6. JavaScript — the chasm

**Done, with a different engine than first planned.** The embedding app runs Boa (a pure-Rust
ECMAScript engine) rather than QuickJS: the machine has no C toolchain for the musl target and the
project's goal is Rust. The narrow interface survives: this crate stays `forbid(unsafe_code)` and
knows nothing about JavaScript; it exposes mutation, queries, form state, event paths and hit
testing, and the app (`apps/tinyweb/src/js.rs`) lends the page to about fifty id-based natives while
a script runs. `prelude.js` builds `document`, elements, `classList`, `style`, `dataset`, events
(capture, target, bubble, `on*` attributes), timers, `fetch`, `XMLHttpRequest`, storage, `URL`,
`location` and stubs for the observer APIs. Verified in the guest (`pages/jstest.html`). Not done: ES
modules, WebAssembly, canvas and WebGL, workers, `Intl` beyond a shim, per-script time budgets beyond
Boa's loop and recursion limits.

Honest expectation: this is the largest single item on this page, measured in months. It is
also what separates a renderer from a browser. Everything above is ordered so that when JS
lands, the invalidation machinery it needs already exists.

## 7. Security and sandboxing

tinyweb's sandbox is the operating system, not the engine: on TinyOS the browser already runs
as a user process touching the world through four narrow syscalls (fetch, window open/draw,
events). As TinyOS gains per-process address spaces, the design becomes: one renderer process
per tab, no direct file access, network only through the fetch service. Inside the engine:
`forbid(unsafe_code)` holds, all decoders fail closed with dimension caps, and every allocation
driven by network input is size-capped. The biggest real-world win is process isolation, and
that is kernel work — the engine stays out of the way of it.

## 8. Memory management

Arenas for DOM and display list (bulk free per page), interned styles, zero-copy text atoms,
bounded caches with simple eviction (glyphs, images, tiles). No garbage collector, ever; page
teardown is one big drop. Memory ceiling enforced per resource class so one page cannot eat the
machine — already true for images, extend to everything.

## The order of attack

1. TrueType text with correct metrics and a glyph cache (done)
2. Zero-copy atoms + rule indexing (done)
3. Floats, then `position` (done)
4. HTTP/1.1 client: keep-alive, compression, cookies, redirects (done for http; https waits for a TLS stream)
5. Tile cache + dirty-region scrolling (tile cache done; a damage-rect API on top of the tile hashes is not)
6. Flexbox and grid (done)
7. JavaScript + DOM mutation + events (done on Boa)
8. Incremental relayout (style invalidation is incremental; layout is a full pass)

Each step ships working and tested. There is no big-bang rewrite anywhere in this plan.
