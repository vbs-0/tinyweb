# Notice

tinyweb is original code. Nothing here is copied from another browser engine. These projects and
documents were read and used as references for how a small engine is structured and how browsers
behave:

- the HTML Standard and the CSS 2.1 specification (WHATWG, W3C): tokenization, tree construction,
  the cascade, the box model, margin collapsing and the table layout algorithm;
- `robinson` by Matt Brubeck (MIT): the shape of a minimal parse, style, layout and paint pipeline;
- NetSurf (GPL-2.0): proof that a small C engine can render real pages, and its split into parser,
  CSS, layout and frontend;
- Ladybird / LibWeb (BSD-2-Clause): how the specifications map to code.

Third-party code that ships with this crate:

- `font8x8` (MIT), the 8x8 bitmap glyphs, whose data is in the public domain.
- `miniz_oxide` (MIT / Zlib / Apache-2.0): zlib inflate for the PNG decoder, and deflate for the
  PNG-writing example.
- `zune-jpeg` (MIT / Apache-2.0 / Zlib): JPEG decoding. PNG and GIF are decoded by tinyweb itself.
