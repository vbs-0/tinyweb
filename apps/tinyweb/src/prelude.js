// The web platform tinyweb gives scripts: DOM wrappers over the native __ functions, events, timers,
// fetch, storage and the usual stubs. Written in plain ES2020 for Boa.
(function (g) {
'use strict';
const ids = s => (s === '' ? [] : s.split(',').map(Number));
const nodes = new Map();
const listeners = typeof WeakMap === "function" ? new WeakMap() : new Map();
const elementProtos = {};
let currentScript = -1;
g.__currentScript = -1;
const kebab = s => s.replace(/[A-Z]/g, m => '-' + m.toLowerCase());
const camel = s => s.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
const report = e => __log('error', String((e && e.stack) || e));

function wrap(id) {
  if (id === null || id === undefined || id < 0) return null;
  let n = nodes.get(id);
  if (!n) {
    const t = __type(id);
    const proto = t === 1 ? elementProtos[__tag(id)] || HTMLElement.prototype : t === 3 ? Text.prototype : t === 8 ? Comment.prototype : t === 9 ? Document.prototype : t === 11 ? DocumentFragment.prototype : Node.prototype;
    n = Object.create(proto);
    Object.defineProperty(n, '__id', { value: id });
    nodes.set(id, n);
  }
  return n;
}
const unwrap = n => { if (!n || typeof n.__id !== 'number') throw new TypeError('not a Node'); return n.__id; };
const list = s => ids(s).map(wrap);

// ---- events ---------------------------------------------------------------------------
class Event {
  constructor(type, init) { init = init || {}; this.type = String(type); this.bubbles = !!init.bubbles; this.cancelable = !!init.cancelable; this.composed = !!init.composed; this.defaultPrevented = false; this.target = null; this.currentTarget = null; this.eventPhase = 0; this.timeStamp = __now(); this.isTrusted = false; this.__stop = false; this.__stopNow = false; }
  preventDefault() { if (this.cancelable) this.defaultPrevented = true; }
  stopPropagation() { this.__stop = true; }
  stopImmediatePropagation() { this.__stop = true; this.__stopNow = true; }
  composedPath() { return []; }
}
class UIEvent extends Event { constructor(t, i) { super(t, i); i = i || {}; this.detail = i.detail || 0; this.view = g; } }
class MouseEvent extends UIEvent { constructor(t, i) { super(t, i); i = i || {}; this.clientX = i.clientX || 0; this.clientY = i.clientY || 0; this.pageX = this.clientX; this.pageY = this.clientY + (g.scrollY || 0); this.screenX = this.clientX; this.screenY = this.clientY; this.button = i.button || 0; this.buttons = i.buttons || 0; this.ctrlKey = !!i.ctrlKey; this.shiftKey = !!i.shiftKey; this.altKey = !!i.altKey; this.metaKey = !!i.metaKey; this.relatedTarget = null; } }
class KeyboardEvent extends UIEvent { constructor(t, i) { super(t, i); i = i || {}; this.key = i.key || ''; this.code = i.code || ''; this.keyCode = i.keyCode || 0; this.which = this.keyCode; this.ctrlKey = !!i.ctrlKey; this.shiftKey = !!i.shiftKey; this.altKey = !!i.altKey; this.metaKey = !!i.metaKey; this.repeat = false; } }
class FocusEvent extends UIEvent {}
class InputEvent extends UIEvent { constructor(t, i) { super(t, i); i = i || {}; this.data = i.data || null; this.inputType = i.inputType || 'insertText'; } }
class CustomEvent extends Event { constructor(t, i) { super(t, i); this.detail = i && i.detail !== undefined ? i.detail : null; } }
Object.assign(g, { Event, UIEvent, MouseEvent, KeyboardEvent, FocusEvent, InputEvent, CustomEvent, PointerEvent: MouseEvent, WheelEvent: MouseEvent, TouchEvent: UIEvent });

class EventTarget {
  addEventListener(type, fn, opts) {
    if (!fn) return;
    const capture = opts === true || !!(opts && opts.capture);
    let l = listeners.get(this); if (!l) listeners.set(this, (l = []));
    if (l.some(x => x.fn === fn && x.type === type && x.capture === capture)) return;
    l.push({ type: String(type), fn, capture, once: !!(opts && opts.once) });
  }
  removeEventListener(type, fn, opts) {
    const capture = opts === true || !!(opts && opts.capture); const l = listeners.get(this); if (!l) return;
    const i = l.findIndex(x => x.fn === fn && x.type === type && x.capture === capture); if (i >= 0) l.splice(i, 1);
  }
  dispatchEvent(ev) { return dispatch(this, ev); }
  __key() { return typeof this.__id === 'number' ? 'n' + this.__id : 'w'; }
  __up() { return null; }
}
const win = { __key: () => 'w', __up: () => null };
function dispatch(target, ev) {
  ev.target = target;
  const path = []; for (let c = target; c; c = c.__up()) path.push(c);
  if (target !== g && target !== win) path.push(win);
  const run = (t, phase) => {
    ev.currentTarget = t === win ? g : t; ev.eventPhase = phase;
    const l = (listeners.get(t) || []).filter(x => x.type === ev.type && (phase === 2 || x.capture === (phase === 1)));
    for (const x of l.slice()) {
      if (x.once) t === win ? EventTarget.prototype.removeEventListener.call(win, x.type, x.fn, x.capture) : t.removeEventListener(x.type, x.fn, x.capture);
      try { typeof x.fn === 'function' ? x.fn.call(ev.currentTarget, ev) : x.fn.handleEvent(ev); } catch (e) { report(e); }
      if (ev.__stopNow) return;
    }
    if (phase !== 1 && typeof t.__id === 'number' && __type(t.__id) === 1) {
      const code = __attr(t.__id, 'on' + ev.type);
      if (code) { try { new Function('event', code).call(t, ev); } catch (e) { report(e); } }
      const h = t['on' + ev.type]; if (typeof h === 'function') { try { if (h.call(t, ev) === false) ev.preventDefault(); } catch (e) { report(e); } }
    }
  };
  for (let i = path.length - 1; i > 0 && !ev.__stop; i--) run(path[i], 1);
  if (!ev.__stop) run(path[0], 2);
  if (ev.bubbles) for (let i = 1; i < path.length && !ev.__stop; i++) run(path[i], 3);
  ev.currentTarget = null; ev.eventPhase = 0;
  return !ev.defaultPrevented;
}
const bubbling = new Set(['click', 'mousedown', 'mouseup', 'mousemove', 'mouseover', 'mouseout', 'keydown', 'keyup', 'keypress', 'input', 'change', 'submit', 'focusin', 'focusout', 'dblclick', 'contextmenu', 'wheel', 'select']);
g.__dispatchNative = function (id, type, init) {
  init = init || {}; init.bubbles = bubbling.has(type); init.cancelable = type !== 'scroll' && type !== 'load';
  const cls = /^(click|mouse|dblclick|contextmenu|wheel)/.test(type) ? MouseEvent : /^key/.test(type) ? KeyboardEvent : /^(focus|blur)/.test(type) ? FocusEvent : type === 'input' ? InputEvent : Event;
  const target = id < 0 ? g : wrap(id);
  const ev = new cls(type, init); ev.isTrusted = true;
  return dispatch(target === g ? win : target, ev);
};

// ---- the DOM --------------------------------------------------------------------------
class Node extends EventTarget {
  get nodeType() { return __type(this.__id); }
  get nodeName() { const t = this.nodeType; return t === 1 ? __tag(this.__id).toUpperCase() : t === 3 ? '#text' : t === 8 ? '#comment' : t === 9 ? '#document' : '#document-fragment'; }
  get parentNode() { return wrap(__parent(this.__id)); }
  get parentElement() { const p = this.parentNode; return p && p.nodeType === 1 ? p : null; }
  get childNodes() { return list(__children(this.__id)); }
  get firstChild() { return this.childNodes[0] || null; }
  get lastChild() { const c = this.childNodes; return c[c.length - 1] || null; }
  get nextSibling() { const p = this.parentNode; if (!p) return null; const c = p.childNodes; return c[c.findIndex(n => n.__id === this.__id) + 1] || null; }
  get previousSibling() { const p = this.parentNode; if (!p) return null; const c = p.childNodes; const i = c.findIndex(n => n.__id === this.__id); return i > 0 ? c[i - 1] : null; }
  get isConnected() { let n = this; while (n) { if (n.__id === 0) return true; n = n.parentNode; } return false; }
  get ownerDocument() { return document; }
  get textContent() { return this.nodeType === 3 || this.nodeType === 8 ? __data(this.__id) : __text(this.__id); }
  set textContent(v) { this.nodeType === 3 || this.nodeType === 8 ? __settext(this.__id, String(v)) : __settext(this.__id, String(v == null ? '' : v)); }
  appendChild(c) { if (!__append(this.__id, unwrap(c))) throw new Error('HierarchyRequestError'); return c; }
  insertBefore(c, ref) { if (!__insert(this.__id, unwrap(c), ref ? unwrap(ref) : -1)) throw new Error('HierarchyRequestError'); return c; }
  removeChild(c) { if (c.parentNode !== this) throw new Error('NotFoundError'); __remove(unwrap(c)); return c; }
  replaceChild(n, o) { __replace(this.__id, unwrap(n), unwrap(o)); return o; }
  cloneNode(deep) { return wrap(__clone(this.__id, !!deep)); }
  contains(n) { while (n) { if (n.__id === this.__id) return true; n = n.parentNode; } return false; }
  hasChildNodes() { return this.childNodes.length > 0; }
  normalize() {}
  getRootNode() { let n = this; while (n.parentNode) n = n.parentNode; return n; }
  __up() { return this.parentNode || (this.__id === 0 ? null : null); }
}
Node.ELEMENT_NODE = 1; Node.TEXT_NODE = 3; Node.COMMENT_NODE = 8; Node.DOCUMENT_NODE = 9; Node.DOCUMENT_FRAGMENT_NODE = 11;
class CharacterData extends Node { get data() { return __data(this.__id); } set data(v) { __settext(this.__id, String(v)); } get nodeValue() { return this.data; } set nodeValue(v) { this.data = v; } get length() { return this.data.length; } }
class Text extends CharacterData { get wholeText() { return this.data; } }
class Comment extends CharacterData {}
const parentMixin = {
  get children() { return this.childNodes.filter(n => n.nodeType === 1); },
  get childElementCount() { return this.children.length; },
  get firstElementChild() { return this.children[0] || null; },
  get lastElementChild() { const c = this.children; return c[c.length - 1] || null; },
  querySelector(s) { return wrap(ids(__qs(this.__id, String(s), false))[0] ?? -1); },
  querySelectorAll(s) { return list(__qs(this.__id, String(s), true)); },
  append(...a) { for (const x of a) this.appendChild(typeof x === 'object' && x ? x : document.createTextNode(String(x))); },
  prepend(...a) { const f = this.firstChild; for (const x of a) this.insertBefore(typeof x === 'object' && x ? x : document.createTextNode(String(x)), f); },
  replaceChildren(...a) { this.textContent = ''; this.append(...a); },
  getElementsByTagName(t) { return list(__bytag(this.__id, String(t))); },
  getElementsByClassName(c) { return list(__byclass(this.__id, String(c))); },
};
function mix(cls, src) { for (const k of Object.getOwnPropertyNames(src)) Object.defineProperty(cls.prototype, k, Object.getOwnPropertyDescriptor(src, k)); }
class DocumentFragment extends Node { getElementById(i) { return this.querySelector('#' + i); } }
mix(DocumentFragment, parentMixin);

function styleEntries(el) { const out = []; for (const part of (__attr(el.__id, 'style') || '').split(';')) { const i = part.indexOf(':'); if (i > 0) out.push([part.slice(0, i).trim(), part.slice(i + 1).trim()]); } return out; }
function writeStyle(el, entries) { __setattr(el.__id, 'style', entries.map(([k, v]) => k + ': ' + v).join('; ')); }
class CSSStyleDeclaration {
  constructor(el) { Object.defineProperty(this, '__el', { value: el }); }
  getPropertyValue(n) { const e = styleEntries(this.__el).find(([k]) => k === kebab(n)); return e ? e[1].replace(/\s*!important$/, '') : ''; }
  setProperty(n, v, p) { const key = kebab(n); const entries = styleEntries(this.__el).filter(([k]) => k !== key); if (v !== '' && v != null) entries.push([key, String(v) + (p === 'important' ? ' !important' : '')]); writeStyle(this.__el, entries); }
  removeProperty(n) { const old = this.getPropertyValue(n); this.setProperty(n, ''); return old; }
  get cssText() { return __attr(this.__el.__id, 'style') || ''; }
  set cssText(v) { __setattr(this.__el.__id, 'style', String(v)); }
  get length() { return styleEntries(this.__el).length; }
  item(i) { const e = styleEntries(this.__el)[i]; return e ? e[0] : ''; }
}
function makeStyle(el) {
  const decl = new CSSStyleDeclaration(el);
  return new Proxy(decl, {
    get(t, k) { if (typeof k === 'symbol' || k in t) return t[k]; return t.getPropertyValue(k === 'cssFloat' ? 'float' : k); },
    set(t, k, v) { if (k === 'cssText') t.cssText = v; else t.setProperty(k === 'cssFloat' ? 'float' : k, v); return true; },
  });
}
function makeClassList(el) {
  const tokens = () => (el.getAttribute('class') || '').split(/\s+/).filter(Boolean);
  const save = t => el.setAttribute('class', t.join(' '));
  return {
    get length() { return tokens().length; }, get value() { return el.className; }, item: i => tokens()[i] ?? null,
    contains: c => tokens().includes(c),
    add(...c) { const t = tokens(); for (const x of c) if (!t.includes(x)) t.push(x); save(t); },
    remove(...c) { save(tokens().filter(x => !c.includes(x))); },
    toggle(c, force) { const has = tokens().includes(c); const on = force === undefined ? !has : !!force; if (on && !has) this.add(c); if (!on && has) this.remove(c); return on; },
    replace(a, b) { const t = tokens(); const i = t.indexOf(a); if (i < 0) return false; t[i] = b; save(t); return true; },
    forEach(f) { tokens().forEach(f); }, [Symbol.iterator]() { return tokens()[Symbol.iterator](); }, toString() { return el.className; },
  };
}
function makeDataset(el) {
  return new Proxy({}, {
    get: (t, k) => (typeof k === 'string' ? el.getAttribute('data-' + kebab(k)) ?? undefined : undefined),
    set: (t, k, v) => { el.setAttribute('data-' + kebab(k), String(v)); return true; },
    has: (t, k) => el.hasAttribute('data-' + kebab(String(k))),
    deleteProperty: (t, k) => { el.removeAttribute('data-' + kebab(k)); return true; },
    ownKeys: () => el.getAttributeNames().filter(n => n.startsWith('data-')).map(n => camel(n.slice(5))),
    getOwnPropertyDescriptor: (t, k) => (el.hasAttribute('data-' + kebab(String(k))) ? { value: el.getAttribute('data-' + kebab(String(k))), enumerable: true, configurable: true, writable: true } : undefined),
  });
}
function rect(el) { const r = __rect(el.__id); const [x, y, w, h] = r ? r.split(',').map(Number) : [0, 0, 0, 0]; return { x, y, w, h }; }
class Element extends Node {
  get tagName() { return __tag(this.__id).toUpperCase(); }
  get localName() { return __tag(this.__id); }
  get id() { return __attr(this.__id, 'id') || ''; } set id(v) { __setattr(this.__id, 'id', String(v)); }
  get className() { return __attr(this.__id, 'class') || ''; } set className(v) { __setattr(this.__id, 'class', String(v)); }
  get classList() { return makeClassList(this); }
  get dataset() { return makeDataset(this); }
  get style() { return this.__style || (Object.defineProperty(this, '__style', { value: makeStyle(this) }), this.__style); }
  set style(v) { this.style.cssText = String(v); }
  get attributes() { return this.getAttributeNames().map(n => ({ name: n, value: this.getAttribute(n), nodeName: n, nodeValue: this.getAttribute(n) })); }
  getAttribute(n) { return __attr(this.__id, String(n)); }
  setAttribute(n, v) { __setattr(this.__id, String(n), String(v)); }
  removeAttribute(n) { __rmattr(this.__id, String(n)); }
  hasAttribute(n) { return __attr(this.__id, String(n)) !== null; }
  toggleAttribute(n, force) { const has = this.hasAttribute(n); const on = force === undefined ? !has : !!force; on ? this.setAttribute(n, '') : this.removeAttribute(n); return on; }
  getAttributeNames() { const s = __attrs(this.__id); return s ? s.split('\u0002').map(p => p.split('\u0001')[0]) : []; }
  get innerHTML() { return __html(this.__id); } set innerHTML(v) { __sethtml(this.__id, String(v)); }
  get outerHTML() { return __outer(this.__id); }
  get innerText() { return __text(this.__id); } set innerText(v) { __settext(this.__id, String(v)); }
  insertAdjacentHTML(pos, html) { __adjacent(this.__id, String(pos).toLowerCase(), String(html)); }
  insertAdjacentElement(pos, el) { const p = String(pos).toLowerCase(); if (p === 'beforebegin') this.parentNode.insertBefore(el, this); else if (p === 'afterbegin') this.insertBefore(el, this.firstChild); else if (p === 'beforeend') this.appendChild(el); else this.parentNode.insertBefore(el, this.nextSibling); return el; }
  matches(s) { return __matches(this.__id, String(s)); }
  closest(s) { return wrap(__closest(this.__id, String(s))); }
  remove() { __remove(this.__id); }
  before(...a) { for (const x of a) this.parentNode.insertBefore(typeof x === 'object' ? x : document.createTextNode(String(x)), this); }
  after(...a) { const n = this.nextSibling, p = this.parentNode; for (const x of a) p.insertBefore(typeof x === 'object' ? x : document.createTextNode(String(x)), n); }
  replaceWith(...a) { this.before(...a); this.remove(); }
  get nextElementSibling() { let n = this.nextSibling; while (n && n.nodeType !== 1) n = n.nextSibling; return n; }
  get previousElementSibling() { let n = this.previousSibling; while (n && n.nodeType !== 1) n = n.previousSibling; return n; }
  getBoundingClientRect() { const r = rect(this); const y = r.y - (g.scrollY || 0); return { x: r.x, y, left: r.x, top: y, width: r.w, height: r.h, right: r.x + r.w, bottom: y + r.h, toJSON() { return this; } }; }
  getClientRects() { return [this.getBoundingClientRect()]; }
  get offsetWidth() { return rect(this).w; } get offsetHeight() { return rect(this).h; } get offsetLeft() { return rect(this).x; } get offsetTop() { return rect(this).y; }
  get clientWidth() { return rect(this).w; } get clientHeight() { return rect(this).h; } get clientLeft() { return 0; } get clientTop() { return 0; }
  get scrollWidth() { return rect(this).w; } get scrollHeight() { return rect(this).h; } get scrollTop() { return 0; } set scrollTop(v) {} get scrollLeft() { return 0; } set scrollLeft(v) {}
  get offsetParent() { return this.parentElement; }
  scrollIntoView() { __scrollto(Math.max(0, rect(this).y - 20)); }
  scrollTo() {} scroll() {} animate() { return { cancel() {}, finished: Promise.resolve(), onfinish: null }; }
  focus() { __focus(this.__id); dispatch(this, new FocusEvent('focus')); dispatch(this, new FocusEvent('focusin', { bubbles: true })); }
  blur() { if (__active() === this.__id) { __blur(); dispatch(this, new FocusEvent('blur')); dispatch(this, new FocusEvent('focusout', { bubbles: true })); } }
  click() {
    if (this.disabled) return;
    if (!dispatch(this, new MouseEvent('click', { bubbles: true, cancelable: true }))) return;
    const tag = this.localName, type = (this.getAttribute('type') || '').toLowerCase();
    if (tag === 'a' && this.hasAttribute('href')) location.assign(this.getAttribute('href'));
    else if (tag === 'input' && (type === 'checkbox' || type === 'radio')) { __setchecked(this.__id, type === 'radio' ? true : !__checked(this.__id)); dispatch(this, new Event('input', { bubbles: true })); dispatch(this, new Event('change', { bubbles: true })); }
    else if ((tag === 'button' && type !== 'button' && type !== 'reset') || (tag === 'input' && (type === 'submit' || type === 'image'))) { const f = this.closest('form'); if (f) f.requestSubmit(); }
  }
  attachShadow() { return this; } get shadowRoot() { return null; }
  get hidden() { return this.hasAttribute('hidden'); } set hidden(v) { v ? this.setAttribute('hidden', '') : this.removeAttribute('hidden'); }
  get title() { return this.getAttribute('title') || ''; } set title(v) { this.setAttribute('title', v); }
  get lang() { return this.getAttribute('lang') || ''; } set lang(v) { this.setAttribute('lang', v); }
  get tabIndex() { const t = this.getAttribute('tabindex'); return t === null ? -1 : +t; } set tabIndex(v) { this.setAttribute('tabindex', v); }
  get slot() { return ''; } get namespaceURI() { return 'http://www.w3.org/1999/xhtml'; }
}
mix(Element, parentMixin);
for (const ev of ['click', 'input', 'change', 'submit', 'keydown', 'keyup', 'keypress', 'focus', 'blur', 'mousedown', 'mouseup', 'mouseover', 'mouseout', 'mousemove', 'load', 'error', 'scroll', 'dblclick', 'contextmenu', 'touchstart', 'touchend', 'wheel']) {
  Object.defineProperty(Element.prototype, 'on' + ev, { get() { return (this.__h && this.__h[ev]) || null; }, set(v) { if (!this.__h) Object.defineProperty(this, '__h', { value: {} }); this.__h[ev] = v; }, configurable: true });
}
const reflect = (cls, props) => { for (const [prop, attr] of props) Object.defineProperty(cls.prototype, prop, { get() { return this.getAttribute(attr) ?? ''; }, set(v) { this.setAttribute(attr, v); }, configurable: true }); };
const reflectBool = (cls, props) => { for (const [prop, attr] of props) Object.defineProperty(cls.prototype, prop, { get() { return this.hasAttribute(attr); }, set(v) { v ? this.setAttribute(attr, '') : this.removeAttribute(attr); }, configurable: true }); };
class HTMLElement extends Element {}
reflect(HTMLElement, [['name', 'name'], ['placeholder', 'placeholder'], ['alt', 'alt'], ['rel', 'rel'], ['target', 'target'], ['htmlFor', 'for'], ['accept', 'accept'], ['min', 'min'], ['max', 'max'], ['pattern', 'pattern'], ['autocomplete', 'autocomplete'], ['method', 'method'], ['enctype', 'enctype'], ['media', 'media'], ['download', 'download'], ['crossOrigin', 'crossorigin'], ['loading', 'loading'], ['srcset', 'srcset'], ['sizes', 'sizes'], ['as', 'as'], ['content', 'content'], ['charset', 'charset'], ['httpEquiv', 'http-equiv'], ['label', 'label']]);
reflectBool(HTMLElement, [['disabled', 'disabled'], ['readOnly', 'readonly'], ['required', 'required'], ['multiple', 'multiple'], ['async', 'async'], ['defer', 'defer'], ['autofocus', 'autofocus'], ['noValidate', 'novalidate'], ['open', 'open'], ['selected', 'selected'], ['controls', 'controls'], ['autoplay', 'autoplay'], ['loop', 'loop'], ['muted', 'muted']]);
const absUrl = v => (v ? new URL(v, __base()).href : '');
for (const [prop, attr] of [['href', 'href'], ['src', 'src'], ['action', 'action'], ['poster', 'poster']]) Object.defineProperty(HTMLElement.prototype, prop, { get() { const v = this.getAttribute(attr); return v === null ? '' : absUrl(v); }, set(v) { this.setAttribute(attr, v); }, configurable: true });
Object.defineProperty(HTMLElement.prototype, 'type', { get() { return (this.getAttribute('type') || (this.localName === 'button' ? 'submit' : this.localName === 'select' ? 'select-one' : this.localName === 'textarea' ? 'textarea' : 'text')).toLowerCase(); }, set(v) { this.setAttribute('type', v); }, configurable: true });
Object.defineProperty(HTMLElement.prototype, 'value', { get() { return this.localName === 'li' || !['input', 'textarea', 'select', 'option', 'button'].includes(this.localName) ? this.getAttribute('value') ?? '' : this.localName === 'option' ? (this.getAttribute('value') ?? this.textContent.trim()) : __value(this.__id); }, set(v) { ['input', 'textarea', 'select'].includes(this.localName) ? __setvalue(this.__id, String(v)) : this.setAttribute('value', v); }, configurable: true });
Object.defineProperty(HTMLElement.prototype, 'defaultValue', { get() { return this.getAttribute('value') ?? ''; } });
Object.defineProperty(HTMLElement.prototype, 'checked', { get() { return __checked(this.__id); }, set(v) { __setchecked(this.__id, !!v); }, configurable: true });
Object.defineProperty(HTMLElement.prototype, 'selectedIndex', { get() { const o = this.options; for (let i = 0; i < o.length; i++) if (__checked(o[i].__id)) return i; return o.length ? 0 : -1; }, set(i) { const o = this.options; o.forEach((x, n) => __setchecked(x.__id, n === i)); }, configurable: true });
Object.defineProperty(HTMLElement.prototype, 'options', { get() { return this.querySelectorAll('option'); } });
Object.defineProperty(HTMLElement.prototype, 'form', { get() { return this.closest('form'); } });
Object.defineProperty(HTMLElement.prototype, 'elements', { get() { return this.querySelectorAll('input,select,textarea,button'); } });
Object.defineProperty(HTMLElement.prototype, 'content', { get() { const c = __template(this.__id); return c >= 0 ? wrap(c) : undefined; }, configurable: true });
Object.defineProperty(HTMLElement.prototype, 'naturalWidth', { get() { return rect(this).w; } });
Object.defineProperty(HTMLElement.prototype, 'naturalHeight', { get() { return rect(this).h; } });
Object.defineProperty(HTMLElement.prototype, 'width', { get() { return rect(this).w || +(this.getAttribute('width') || 0); }, set(v) { this.setAttribute('width', v); }, configurable: true });
Object.defineProperty(HTMLElement.prototype, 'height', { get() { return rect(this).h || +(this.getAttribute('height') || 0); }, set(v) { this.setAttribute('height', v); }, configurable: true });
Object.defineProperty(HTMLElement.prototype, 'complete', { get() { return true; } });
Object.defineProperty(HTMLElement.prototype, 'text', { get() { return this.textContent; }, set(v) { this.textContent = v; }, configurable: true });
Object.assign(HTMLElement.prototype, {
  select() { __focus(this.__id); }, setSelectionRange() {}, setCustomValidity() {}, checkValidity() { return true; }, reportValidity() { return true; },
  submit() { __submit(this.__id); }, requestSubmit() { if (dispatch(this, new Event('submit', { bubbles: true, cancelable: true }))) __submit(this.__id); },
  reset() { this.querySelectorAll('input,textarea').forEach(e => { __setvalue(e.__id, e.getAttribute('value') ?? ''); __setchecked(e.__id, e.hasAttribute('checked')); }); },
  load() {}, play() { return Promise.resolve(); }, pause() {}, decode() { return Promise.resolve(); },
  getContext(kind) {
    // TinyOS has no GPU and tinyweb draws no canvas: WebGL contexts do not exist, exactly as in a
    // browser without WebGL support, so a page can detect it and show its own message instead of
    // drawing into a stub that silently swallows everything. 2D gets a no-op stub.
    const k = String(kind || '').toLowerCase();
    if (k.indexOf('webgl') >= 0 || k === 'experimental-webgl') return null;
    const stub = new Proxy(function () {}, { get: (t, key) => (key === 'canvas' ? this : key === 'measureText' ? () => ({ width: 0 }) : typeof key === 'symbol' ? undefined : () => stub), set: () => true, apply: () => stub });
    return stub;
  },
  toDataURL() { return 'data:,'; },
});
class Document extends Node {
  get documentElement() { return wrap(__find('html')); } get body() { return wrap(__find('body')); } get head() { return wrap(__find('head')); }
  get title() { return __title(); } set title(v) { let t = wrap(__find('title')); if (!t) { t = this.createElement('title'); this.head.appendChild(t); } t.textContent = v; }
  get readyState() { return readyState; } get URL() { return location.href; } get documentURI() { return location.href; } get baseURI() { return location.href; } get referrer() { return ''; }
  get characterSet() { return 'UTF-8'; } get contentType() { return 'text/html'; } get compatMode() { return 'CSS1Compat'; } get domain() { return location.hostname; }
  get currentScript() { return wrap(g.__currentScript); } get activeElement() { return wrap(__active()) || this.body; } get defaultView() { return g; } get hidden() { return false; } get visibilityState() { return 'visible'; }
  get cookie() { return __cookie(''); } set cookie(v) { __cookie(String(v)); }
  get forms() { return this.querySelectorAll('form'); } get images() { return this.querySelectorAll('img'); } get links() { return this.querySelectorAll('a[href]'); } get scripts() { return this.querySelectorAll('script'); }
  createElement(t) { return wrap(__create(String(t))); } createElementNS(ns, t) { return wrap(__create(String(t))); } createTextNode(s) { return wrap(__createtext(String(s))); } createComment(s) { return wrap(__createcomment(String(s))); } createDocumentFragment() { return wrap(__createfrag()); }
  createEvent(t) { return /mouse/i.test(t) ? new MouseEvent('') : /key/i.test(t) ? new KeyboardEvent('') : new Event(''); }
  createRange() { return { setStart() {}, setEnd() {}, selectNodeContents() {}, collapse() {}, getBoundingClientRect: () => ({ top: 0, left: 0, width: 0, height: 0 }), createContextualFragment: h => { const f = this.createDocumentFragment(); const d = this.createElement('div'); d.innerHTML = h; while (d.firstChild) f.appendChild(d.firstChild); return f; } }; }
  getElementById(i) { return wrap(__byid(String(i))); }
  getElementsByName(n) { return this.querySelectorAll('[name="' + n + '"]'); }
  elementFromPoint() { return null; } elementsFromPoint() { return []; } hasFocus() { return true; } execCommand() { return false; } getSelection() { return { removeAllRanges() {}, addRange() {}, toString: () => '', rangeCount: 0 }; }
  write(...a) { const s = wrap(g.__currentScript); const h = a.join(''); if (s) s.insertAdjacentHTML('beforebegin', h); else this.body.insertAdjacentHTML('beforeend', h); } writeln(...a) { this.write(...a, '\n'); } open() {} close() {}
  importNode(n, deep) { return n.cloneNode(deep); } adoptNode(n) { return n; }
}
mix(Document, parentMixin);
let cookieJar = '', readyState = 'loading';
function tagClass(name, tags) { const c = { [name]: class extends HTMLElement {} }[name]; for (const t of tags) elementProtos[t] = c.prototype; g[name] = c; return c; }
tagClass('HTMLInputElement', ['input']); tagClass('HTMLFormElement', ['form']); tagClass('HTMLSelectElement', ['select']); tagClass('HTMLTextAreaElement', ['textarea']); tagClass('HTMLAnchorElement', ['a']); tagClass('HTMLImageElement', ['img']);
tagClass('HTMLScriptElement', ['script']); tagClass('HTMLButtonElement', ['button']); tagClass('HTMLCanvasElement', ['canvas']); tagClass('HTMLIFrameElement', ['iframe']); tagClass('HTMLDivElement', ['div']); tagClass('HTMLSpanElement', ['span']); tagClass('HTMLBodyElement', ['body']); tagClass('HTMLTemplateElement', ['template']); tagClass('HTMLOptionElement', ['option']); tagClass('HTMLLinkElement', ['link']); tagClass('HTMLStyleElement', ['style']); tagClass('HTMLVideoElement', ['video']); tagClass('HTMLParagraphElement', ['p']); tagClass('HTMLUListElement', ['ul']); tagClass('HTMLLIElement', ['li']); tagClass('HTMLTableElement', ['table']); tagClass('HTMLLabelElement', ['label']); tagClass('SVGElement', ['svg']); tagClass('HTMLHeadingElement', ['h1', 'h2', 'h3', 'h4', 'h5', 'h6']);
const document = wrap(0);
Object.assign(g, { Node, Element, HTMLElement, Document, DocumentFragment, Text, Comment, CharacterData, EventTarget, CSSStyleDeclaration, document, HTMLCollection: Array, NodeList: Array });
Object.defineProperty(Document.prototype, 'nodeType', { get() { return 9; } });
g.Image = function (w, h) { const i = document.createElement('img'); if (w) i.setAttribute('width', w); if (h) i.setAttribute('height', h); return i; };
g.Option = function (text, value) { const o = document.createElement('option'); if (text) o.textContent = text; if (value !== undefined) o.setAttribute('value', value); return o; };
g.Audio = function () { return document.createElement('audio'); };
g.DOMParser = class { parseFromString(s) { const d = document.createElement('div'); d.innerHTML = s; return { body: d, documentElement: d, querySelector: x => d.querySelector(x), querySelectorAll: x => d.querySelectorAll(x) }; } };
g.XMLSerializer = class { serializeToString(n) { return n.outerHTML; } };

// ---- window ---------------------------------------------------------------------------
for (const m of ['addEventListener', 'removeEventListener', 'dispatchEvent']) g[m] = function (...a) { return m === 'dispatchEvent' ? dispatch(win, a[0]) : EventTarget.prototype[m].apply(win, a); };
Object.assign(g, { window: g, self: g, top: g, parent: g, frames: g, devicePixelRatio: 1, outerWidth: 960, outerHeight: 640, name: '', closed: false, length: 0, screenX: 0, screenY: 0 });
const viewport = () => __viewport().split(',').map(Number);
for (const [k, f] of [['innerWidth', () => viewport()[0]], ['innerHeight', () => viewport()[1]], ['scrollY', () => viewport()[2]], ['pageYOffset', () => viewport()[2]], ['scrollX', () => 0], ['pageXOffset', () => 0]]) Object.defineProperty(g, k, { get: f, configurable: true });
g.scrollTo = g.scroll = function (x, y) { __scrollto(typeof x === 'object' && x ? Math.round(x.top || 0) : Math.round(+y || 0)); };
g.scrollBy = function (x, y) { __scrollto(Math.max(0, viewport()[2] + Math.round(typeof x === 'object' ? x.top || 0 : +y || 0))); };
g.getComputedStyle = function (el) { return new Proxy({}, { get: (t, k) => (k === 'getPropertyValue' ? p => __computed(el.__id, String(p)) : typeof k === 'symbol' ? undefined : __computed(el.__id, kebab(k)) || el.style[k] || '') }); };
g.matchMedia = function (q) { const w = viewport()[0]; const m = /max-width:\s*(\d+)/.exec(q), n = /min-width:\s*(\d+)/.exec(q); const matches = (!m || w <= +m[1]) && (!n || w >= +n[1]) && !/prefers-color-scheme:\s*dark|print/.test(q); return { matches, media: String(q), onchange: null, addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {}, dispatchEvent() { return true; } }; };
g.CSS = { supports: () => false, escape: s => String(s).replace(/[^\w-]/g, c => '\\' + c) };
g.alert = m => __log('alert', String(m)); g.confirm = () => false; g.prompt = () => null; g.print = () => {}; g.focus = () => {}; g.blur = () => {}; g.open = u => { if (u) __navigate(String(u)); return null; }; g.close = () => {};
g.getSelection = () => document.getSelection();
g.requestIdleCallback = fn => setTimeout(() => fn({ didTimeout: false, timeRemaining: () => 10 }), 1); g.cancelIdleCallback = id => clearTimeout(id);
class Observer { constructor(cb) { this.cb = cb; } observe(el) { if (this.immediate) setTimeout(() => this.cb([{ target: el, isIntersecting: true, intersectionRatio: 1, boundingClientRect: el.getBoundingClientRect(), contentRect: el.getBoundingClientRect() }], this), 0); } unobserve() {} disconnect() {} takeRecords() { return []; } }
g.MutationObserver = class extends Observer {}; g.IntersectionObserver = class extends Observer { get immediate() { return true; } }; g.ResizeObserver = class extends Observer {}; g.PerformanceObserver = class extends Observer {};
g.performance = { now: () => __now(), timeOrigin: Date.now(), mark() {}, measure() {}, getEntriesByType: () => [], getEntriesByName: () => [], clearMarks() {}, timing: {} };
g.navigator = { userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:121.0) Gecko/20100101 Firefox/121.0', platform: 'Win32', language: 'en-US', languages: ['en-US', 'en'], cookieEnabled: true, onLine: true, hardwareConcurrency: 1, maxTouchPoints: 0, vendor: '', appName: 'Netscape', appVersion: '5.0', doNotTrack: null, sendBeacon: () => true, clipboard: { writeText: () => Promise.resolve(), readText: () => Promise.resolve('') }, serviceWorker: undefined, mediaDevices: undefined };
g.screen = { width: 960, height: 640, availWidth: 960, availHeight: 640, colorDepth: 24, pixelDepth: 24, orientation: { type: 'landscape-primary' } };
g.crypto = { getRandomValues: a => { for (let i = 0; i < a.length; i++) a[i] = Math.floor(Math.random() * 4294967296); return a; }, randomUUID: () => 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, c => ((Math.random() * 16) | 0).toString(16)) };
g.__importmeta = { url: '', resolve: u => u };
g.__dynimport = () => Promise.reject(new Error('dynamic import is not supported yet'));
g.structuredClone = v => JSON.parse(JSON.stringify(v));
g.Intl = g.Intl || { NumberFormat: class { constructor(l, o) { this.o = o || {}; } format(n) { return String(n); } }, DateTimeFormat: class { format(d) { return new Date(d).toISOString(); } resolvedOptions() { return { timeZone: 'UTC', locale: 'en-US' }; } }, Collator: class { compare(a, b) { return a < b ? -1 : a > b ? 1 : 0; } }, PluralRules: class { select(n) { return n === 1 ? 'one' : 'other'; } }, RelativeTimeFormat: class { format(v, u) { return v + ' ' + u; } }, ListFormat: class { format(l) { return l.join(', '); } } };
g.btoa = s => { const c = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'; s = String(s); let o = ''; for (let i = 0; i < s.length; i += 3) { const a = s.charCodeAt(i), b = s.charCodeAt(i + 1), d = s.charCodeAt(i + 2); o += c[a >> 2] + c[((a & 3) << 4) | (b >> 4 || 0)] + (isNaN(b) ? '=' : c[((b & 15) << 2) | (d >> 6 || 0)]) + (isNaN(d) ? '=' : c[d & 63]); } return o; };
g.atob = s => { const c = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'; s = String(s).replace(/[^A-Za-z0-9+/]/g, ''); let o = '', b = 0, n = 0; for (const ch of s) { b = (b << 6) | c.indexOf(ch); n += 6; if (n >= 8) { n -= 8; o += String.fromCharCode((b >> n) & 255); } } return o; };
g.TextEncoder = class { encode(s) { const b = unescape(encodeURIComponent(String(s))); const a = new Uint8Array(b.length); for (let i = 0; i < b.length; i++) a[i] = b.charCodeAt(i); return a; } };
g.TextDecoder = class { decode(a) { let s = ''; for (const x of a || []) s += String.fromCharCode(x); try { return decodeURIComponent(escape(s)); } catch (e) { return s; } } };
// Real websockets: the emulator owns the connection (TLS, framing, ping/pong) and the guest
// pumps complete messages through a syscall queue. The 10 ms poller shared with fetch drives
// state transitions and message delivery.
const wss = new Map();
function pumpWss() {
  for (const [id, w] of [...wss]) {
    let r = null;
    try { r = JSON.parse(__wsrecv(id, 65536)); } catch (e) { r = { err: -1 }; }
    if (!r) continue;
    const sock = w.sock;
    if (r.err) {
      wss.delete(id);
      if (sock.readyState < 2) { sock.readyState = 3; sock._firews('error'); const ev = new Event('close'); ev.code = 1006; ev.wasClean = false; sock._firews('close', ev); }
      else if (sock.readyState === 2) { sock.readyState = 3; const ev = new Event('close'); ev.code = 1000; ev.wasClean = true; sock._firews('close', ev); }
      continue;
    }
    if (w.state !== 1 && r.state === 1) {
      sock.readyState = 1;
      sock._firews('open');
    }
    w.state = r.state;
    if (r.n) {
      w.parts.push(b64ToBytes(r.chunk));
      if (r.fin) {
        const len = w.parts.reduce((n, p) => n + p.length, 0);
        const whole = new Uint8Array(len);
        let o = 0;
        for (const p of w.parts) { whole.set(p, o); o += p.length; }
        w.parts = [];
        const ev = new Event('message');
        ev.data = r.text ? new TextDecoder().decode(whole) : (sock.binaryType === 'arraybuffer' ? whole.buffer : { size: whole.length, type: '', text: () => Promise.resolve(new TextDecoder().decode(whole)), arrayBuffer: () => Promise.resolve(whole.buffer) });
        sock._firews('message', ev);
      }
    }
    if (r.state >= 2) {
      wss.delete(id);
      if (sock.readyState < 3) {
        sock.readyState = 3;
        if (r.state === 3) sock._firews('error');
        const ev = new Event('close');
        ev.code = r.state === 2 ? 1000 : 1006;
        ev.wasClean = r.state === 2;
        sock._firews('close', ev);
      }
    }
  }
}
g.WebSocket = class extends EventTarget {
  constructor(url, protocols) {
    super();
    this.url = String(url);
    if (!/^(wss?):\/\//.test(this.url)) throw new SyntaxError('WebSocket URL must be ws: or wss:');
    this.protocol = Array.isArray(protocols) ? String(protocols[0] || '') : String(protocols || '');
    this.readyState = 0;
    this.bufferedAmount = 0;
    this.extensions = '';
    this.binaryType = 'blob';
    this.onopen = null; this.onclose = null; this.onerror = null; this.onmessage = null;
    const protos = Array.isArray(protocols) ? protocols.join(', ') : (typeof protocols === 'string' ? protocols : '');
    let id = -1;
    try { id = __wsopen(this.url, protos); } catch (e) { id = -1; }
    if (id < 0) {
      this.readyState = 3;
      addTimer(() => { this._firews('error'); const ev = new Event('close'); ev.code = 1006; ev.wasClean = false; this._firews('close', ev); }, 0, [], -1);
      return;
    }
    this._ws = id;
    wss.set(id, { sock: this, parts: [], state: 0 });
    if (!pollerId) pollerId = setInterval(pollFetches, 10);
  }
  _firews(t, ev) { ev = ev || new Event(t); ev.target = this; const h = this['on' + t]; if (h) try { h.call(this, ev); } catch (e) { report(e); } for (const x of (listeners.get(this) || []).filter(x => x.type === t)) try { x.fn.call(this, ev); } catch (e) { report(e); } }
  send(data) {
    if (this.readyState === 0) throw new Error('WebSocket is not open (still connecting)');
    if (this.readyState !== 1) throw new Error('WebSocket is not open');
    let bytes, text;
    if (typeof data === 'string') { bytes = new TextEncoder().encode(data); text = 1; }
    else if (data instanceof ArrayBuffer) { bytes = new Uint8Array(data); text = 0; }
    else if (data && data.buffer instanceof ArrayBuffer) { bytes = new Uint8Array(data.buffer, data.byteOffset || 0, data.byteLength === undefined ? data.length : data.byteLength); text = 0; }
    else { bytes = new TextEncoder().encode(String(data)); text = 1; }
    const r = __wssend(this._ws, bytesToB64(bytes), text);
    if (r < 0) throw new Error('WebSocket send failed');
  }
  close() {
    if (this.readyState >= 2) return;
    this.readyState = 2;
    try { __wsclose(this._ws); } catch (e) {}
    addTimer(() => {
      if (this.readyState === 3) return;
      this.readyState = 3;
      if (this._ws !== undefined) wss.delete(this._ws);
      const ev = new Event('close');
      ev.code = 1000; ev.wasClean = true;
      this._firews('close', ev);
    }, 500, [], -1);
  }
};
g.WebSocket.CONNECTING = 0; g.WebSocket.OPEN = 1; g.WebSocket.CLOSING = 2; g.WebSocket.CLOSED = 3;

// ---- URL, location, history, storage ----------------------------------------------------
class URLSearchParams {
  constructor(init) { this.p = []; if (typeof init === 'string') { for (const kv of init.replace(/^\?/, '').split('&')) if (kv) { const i = kv.indexOf('='); const d = s => decodeURIComponent(s.replace(/\+/g, ' ')); this.p.push(i < 0 ? [d(kv), ''] : [d(kv.slice(0, i)), d(kv.slice(i + 1))]); } } else if (init && typeof init === 'object') for (const [k, v] of Array.isArray(init) ? init : Object.entries(init)) this.p.push([String(k), String(v)]); }
  get(k) { const e = this.p.find(x => x[0] === k); return e ? e[1] : null; } getAll(k) { return this.p.filter(x => x[0] === k).map(x => x[1]); } has(k) { return this.p.some(x => x[0] === k); }
  set(k, v) { const i = this.p.findIndex(x => x[0] === k); if (i < 0) this.p.push([k, String(v)]); else { this.p[i][1] = String(v); this.p = this.p.filter((x, n) => x[0] !== k || n === i); } } append(k, v) { this.p.push([k, String(v)]); } delete(k) { this.p = this.p.filter(x => x[0] !== k); }
  forEach(f) { this.p.forEach(([k, v]) => f(v, k, this)); } keys() { return this.p.map(x => x[0])[Symbol.iterator](); } values() { return this.p.map(x => x[1])[Symbol.iterator](); } entries() { return this.p.map(x => [x[0], x[1]])[Symbol.iterator](); } [Symbol.iterator]() { return this.entries(); } sort() { this.p.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0)); }
  toString() { const e = s => encodeURIComponent(s).replace(/%20/g, '+'); return this.p.map(([k, v]) => e(k) + '=' + e(v)).join('&'); }
}
class URL {
  constructor(u, base) {
    u = String(u); let m = /^([a-zA-Z][a-zA-Z0-9+.-]*:)(\/\/([^\/?#]*))?([^?#]*)(\?[^#]*)?(#.*)?$/.exec(u);
    if (!m) { if (base === undefined) throw new TypeError('Invalid URL: ' + u); const b = new URL(base); const abs = u.startsWith('//') ? b.protocol + u : u.startsWith('/') ? b.origin + u : u.startsWith('?') ? b.origin + b.pathname + u : u.startsWith('#') ? b.origin + b.pathname + b.search + u : b.origin + b.pathname.replace(/[^\/]*$/, '') + u; m = /^([a-zA-Z][a-zA-Z0-9+.-]*:)(\/\/([^\/?#]*))?([^?#]*)(\?[^#]*)?(#.*)?$/.exec(abs); }
    this.protocol = m[1].toLowerCase(); this.host = (m[3] || '').replace(/^[^@]*@/, ''); this.hostname = this.host.replace(/:\d+$/, ''); this.port = (/:(\d+)$/.exec(this.host) || [])[1] || '';
    const segs = []; for (const s of (m[4] || '/').split('/')) { if (s === '..') segs.pop(); else if (s !== '.') segs.push(s); } this.pathname = segs.join('/') || '/'; if (this.pathname[0] !== '/') this.pathname = '/' + this.pathname;
    this.search = m[5] && m[5] !== '?' ? m[5] : ''; this.hash = m[6] && m[6] !== '#' ? m[6] : ''; this.username = ''; this.password = '';
  }
  get origin() { return this.host ? this.protocol + '//' + this.host : 'null'; } get searchParams() { return new URLSearchParams(this.search); }
  get href() { return this.protocol + (this.host ? '//' + this.host : '') + this.pathname + this.search + this.hash; } toString() { return this.href; } toJSON() { return this.href; }
  static createObjectURL() { return 'blob:tinyweb'; } static revokeObjectURL() {}
}
g.URL = URL; g.URLSearchParams = URLSearchParams;
let loc = null; const here = () => new URL(loc || __base() || 'about:blank');
const location = { get href() { return here().href; }, set href(v) { __navigate(String(v)); }, get origin() { return here().origin; }, get protocol() { return here().protocol; }, get host() { return here().host; }, get hostname() { return here().hostname; }, get port() { return here().port; }, get pathname() { return here().pathname; }, get search() { return here().search; }, get hash() { return here().hash; }, set hash(v) { loc = here().href.split('#')[0] + '#' + String(v).replace(/^#/, ''); dispatch(win, new Event('hashchange')); }, assign(u) { __navigate(String(u)); }, replace(u) { __navigate(String(u)); }, reload() { __navigate(__base()); }, toString() { return here().href; }, ancestorOrigins: [] };
Object.defineProperty(g, 'location', { get: () => location, set: v => __navigate(String(v)), configurable: true });
Object.defineProperty(document, 'location', { get: () => location });
g.history = { length: 1, state: null, scrollRestoration: 'auto', pushState(s, t, u) { this.state = s; if (u) loc = new URL(u, here().href).href; }, replaceState(s, t, u) { this.state = s; if (u) loc = new URL(u, here().href).href; }, back() {}, forward() {}, go() {} };
class Storage { constructor() { const m = new Map(); const self = this; return new Proxy(this, { get: (t, k) => (k === 'getItem' ? x => (m.has(String(x)) ? m.get(String(x)) : null) : k === 'setItem' ? (x, v) => { m.set(String(x), String(v)); } : k === 'removeItem' ? x => { m.delete(String(x)); } : k === 'clear' ? () => m.clear() : k === 'key' ? i => [...m.keys()][i] ?? null : k === 'length' ? m.size : typeof k === 'symbol' ? undefined : m.has(k) ? m.get(k) : undefined), set: (t, k, v) => { m.set(String(k), String(v)); return true; }, has: (t, k) => m.has(String(k)), deleteProperty: (t, k) => { m.delete(String(k)); return true; }, ownKeys: () => [...m.keys()], getOwnPropertyDescriptor: (t, k) => (m.has(String(k)) ? { value: m.get(String(k)), enumerable: true, configurable: true, writable: true } : undefined) }); } }
g.Storage = Storage; g.localStorage = new Storage(); g.sessionStorage = new Storage();

// ---- timers ---------------------------------------------------------------------------
let timerId = 1; const timers = [];
const addTimer = (fn, ms, args, every) => { const id = timerId++; timers.push({ id, due: __now() + Math.max(0, +ms || 0), fn, args, every }); return id; };
g.setTimeout = (fn, ms, ...a) => addTimer(fn, ms, a, -1); g.setInterval = (fn, ms, ...a) => addTimer(fn, Math.max(4, +ms || 0), a, Math.max(4, +ms || 0));
g.clearTimeout = g.clearInterval = id => { const i = timers.findIndex(t => t.id === id); if (i >= 0) timers.splice(i, 1); };
g.requestAnimationFrame = fn => addTimer(() => fn(__now()), 16, [], -1); g.cancelAnimationFrame = g.clearTimeout; const NativePromise = Promise; g.queueMicrotask = fn => NativePromise.resolve().then(fn);
g.__tick = function () {
  let ran = 0;
  for (;;) {
    timers.sort((a, b) => a.due - b.due); const now = __now();
    if (!timers.length || timers[0].due > now || ran >= 60) break;
    const t = timers.shift(); ran++; if (t.every >= 0) { t.due = now + t.every; timers.push(t); }
    try { typeof t.fn === 'function' ? t.fn(...t.args) : (0, eval)(String(t.fn)); } catch (e) { report(e); }
  }
  return timers.length ? Math.max(0, Math.min(...timers.map(t => t.due)) - __now()) : -1;
};

// ---- network --------------------------------------------------------------------------
class Headers { constructor(i) { this.m = {}; if (i) for (const [k, v] of Array.isArray(i) ? i : Object.entries(i)) this.m[String(k).toLowerCase()] = String(v); } get(k) { return this.m[String(k).toLowerCase()] ?? null; } set(k, v) { this.m[String(k).toLowerCase()] = String(v); } has(k) { return String(k).toLowerCase() in this.m; } append(k, v) { this.set(k, v); } delete(k) { delete this.m[String(k).toLowerCase()]; } forEach(f) { for (const k in this.m) f(this.m[k], k); } entries() { return Object.entries(this.m)[Symbol.iterator](); } }
function b64ToBytes(b64) { const bin = atob(b64 || ''); const a = new Uint8Array(bin.length); for (let i = 0; i < bin.length; i++) a[i] = bin.charCodeAt(i); return a; }
function bytesToB64(bytes) { let s = ''; for (let i = 0; i < bytes.length; i++) s += String.fromCharCode(bytes[i]); return btoa(s); }
function headerLines(h) { if (!h) return ''; const hh = h instanceof Headers ? h : new Headers(h); const out = []; hh.forEach((v, k) => out.push(k + ': ' + v)); return out.join('\n'); }
function abortError() { const e = new Error('The operation was aborted.'); e.name = 'AbortError'; return e; }

// Script requests run as host jobs: the network transfer happens on a host thread while the
// browser keeps painting and answering input, and a 10 ms poller settles the promises as
// responses land. The poller only exists while at least one request is in flight.
const fetches = new Map();
let pollerId = 0;
function pollFetches() {
  for (const [id, h] of [...fetches]) {
    if (h.streamResolve && !h.headed) {
      let hd = null;
      try { hd = JSON.parse(__fhead(id)); } catch (e) { hd = null; }
      if (hd && hd.status) {
        h.headed = true;
        fetches.delete(id);
        const res = new Response(new Uint8Array(0), { status: hd.status, url: '', type: hd.type });
        res._sid = id;
        res.body = makeStream(id);
        h.streamResolve(res);
        continue;
      }
    }
    let st = 0;
    try { st = __fpoll(id); } catch (e) { st = -1; }
    if (st === 0) continue;
    fetches.delete(id);
    let r = null;
    if (st === 1) try { r = JSON.parse(__ffinish(id)); } catch (e) { r = null; }
    if (!r || !r.status) { h.fail(); continue; }
    h.done(r);
  }
  pumpStreams();
  pumpWss();
  if (!fetches.size && !streams.size && !wss.size && pollerId) { clearInterval(pollerId); pollerId = 0; }
}
function track(id, handlers) { fetches.set(id, handlers); if (!pollerId) pollerId = setInterval(pollFetches, 10); }

// Streaming bodies: each read() queues a waiter, the poller pulls whatever bytes the host job
// has since produced and hands them out in order. The end of the transfer settles every
// remaining reader with done.
const streams = new Map();
function pumpStreams() {
  for (const [id, st] of [...streams]) {
    let r = null;
    try { r = JSON.parse(__fread(id, 65536)); } catch (e) { r = { chunk: '', done: true }; }
    if (r && r.chunk) st.chunks.push(b64ToBytes(r.chunk));
    if (!r || r.done) st.ended = true;
    while (st.waiters.length && (st.chunks.length || st.ended)) {
      const w = st.waiters.shift();
      if (st.chunks.length) w({ value: st.chunks.shift(), done: false });
      else w({ value: undefined, done: true });
    }
    if (st.ended) { while (st.waiters.length) st.waiters.shift()({ value: undefined, done: true }); streams.delete(id); }
  }
}
function makeStream(id) {
  streams.set(id, { waiters: [], chunks: [], ended: false });
  if (!pollerId) pollerId = setInterval(pollFetches, 10);
  const cancel = () => { try { __fabort(id); } catch (e) {} const st = streams.get(id); if (st) { while (st.waiters.length) st.waiters.shift()({ value: undefined, done: true }); streams.delete(id); } return Promise.resolve(); };
  return {
    getReader() {
      return {
        read() { const st = streams.get(id); if (!st) return Promise.resolve({ value: undefined, done: true }); return new Promise(res => st.waiters.push(res)); },
        cancel,
        releaseLock() {},
      };
    },
    cancel,
    locked: false,
  };
}
function drainStream(res) {
  const reader = res.body.getReader();
  const parts = [];
  const step = () => reader.read().then(({ value, done }) => {
    if (done) {
      const len = parts.reduce((n, p) => n + p.length, 0);
      const out = new Uint8Array(len);
      let o = 0;
      for (const p of parts) { out.set(p, o); o += p.length; }
      return out;
    }
    if (value) parts.push(value);
    return step();
  });
  return step();
}

class Response {
  constructor(body, init) { init = init || {}; this._bytes = body instanceof Uint8Array ? body : new TextEncoder().encode(body == null ? '' : String(body)); this.status = init.status === undefined ? 200 : init.status; this.ok = this.status >= 200 && this.status < 300; this.statusText = init.statusText || ''; this.url = init.url || ''; this.headers = new Headers(init.headers || (init.type ? { 'content-type': init.type } : {})); this.redirected = false; this.type = 'basic'; this.bodyUsed = false; this.body = null; }
  _take() { if (this.bodyUsed) throw new TypeError('Body has already been consumed'); this.bodyUsed = true; return this._bytes; }
  text() { if (this._sid != null) return drainStream(this).then(b => new TextDecoder().decode(b)); return Promise.resolve(new TextDecoder().decode(this._take())); }
  json() { return this.text().then(t => JSON.parse(t)); }
  arrayBuffer() { if (this._sid != null) return drainStream(this).then(b => { const out = new Uint8Array(b.length); out.set(b); return out.buffer; }); const b = this._take(); const out = new Uint8Array(b.length); out.set(b); return Promise.resolve(out.buffer); }
  blob() { const b = this._take(); const type = this.headers.get('content-type') || ''; return Promise.resolve({ size: b.length, type, text: () => Promise.resolve(new TextDecoder().decode(b)), arrayBuffer: () => { const out = new Uint8Array(b.length); out.set(b); return Promise.resolve(out.buffer); } }); }
  clone() { return new Response(this._bytes, { status: this.status, statusText: this.statusText, url: this.url, headers: this.headers }); }
}
g.Headers = Headers; g.Response = Response; g.Request = class { constructor(u, i) { this.url = String(u); Object.assign(this, i || {}); } };

g.AbortController = class {
  constructor() { const id = timerId++; this.signal = new EventTarget(); this.signal.aborted = false; this.signal.__key = () => 'a' + id; this.signal.reason = undefined; }
  abort(reason) { if (this.signal.aborted) return; this.signal.aborted = true; this.signal.reason = reason === undefined ? abortError() : reason; const ev = new Event('abort'); ev.target = this.signal; const l = listeners.get(this.signal) || []; for (const x of l.filter(x => x.type === 'abort')) try { x.fn.call(this.signal, ev); } catch (e) { report(e); } if (this.signal.onabort) try { this.signal.onabort(ev); } catch (e) { report(e); } }
};

g.fetch = (input, init) => new Promise((resolve, reject) => {
  init = init || {};
  const url = typeof input === 'string' || input instanceof URL ? String(input) : input.url;
  if (init.signal && init.signal.aborted) return reject(init.signal.reason || abortError());
  let b64 = '';
  if (init.body != null) b64 = bytesToB64(new TextEncoder().encode(typeof init.body === 'string' ? init.body : String(init.body)));
  let id = -1;
  try { id = __fstart(String(init.method || (input && input.method) || 'GET').toUpperCase(), url, headerLines(init.headers || (input && input.headers)), b64); } catch (e) { id = -1; }
  if (id < 0) return reject(new TypeError('Failed to fetch'));
  fetches.set(id, { streamResolve: resolve, headed: false, done: r => { if (!fetches.has(id)) return; resolve(new Response(b64ToBytes(r.body), { status: r.status, url: r.url, type: r.type })); }, fail: () => reject(new TypeError('Failed to fetch')) });
  if (!pollerId) pollerId = setInterval(pollFetches, 10);
  if (init.signal) init.signal.addEventListener('abort', () => { if (fetches.delete(id)) { try { __fabort(id); } catch (e) {} reject(init.signal.reason || abortError()); } }, { once: true });
});
// The Web Animations API finishes instantly: the final keyframe is applied as
// inline style so entrance animations (framer-motion et al.) never leave content invisible.
if (typeof Element !== 'undefined' && !Element.prototype.animate) Element.prototype.animate = function (frames, opts) {
  try {
    const list = Array.isArray(frames) ? frames : (frames && frames.length ? Array.from(frames) : []);
    const last = list.length ? list[list.length - 1] : (frames && typeof frames === 'object' && !Array.isArray(frames) ? frames : null);
    if (last && typeof last === 'object') for (const k of Object.keys(last)) {
      if (k === 'offset' || k === 'easing' || k === 'composite') continue;
      try { this.style[k] = typeof last[k] === 'string' || typeof last[k] === 'number' ? String(last[k]) : this.style[k]; } catch (e) {}
    }
  } catch (e) {}
  const stub = { playState: 'finished', finished: Promise.resolve(), onfinish: null, oncancel: null,
    cancel() {}, play() {}, pause() {}, finish() {}, reverse() {}, commitStyles() {}, persist() {}, updatePlaybackRate() {}, addEventListener() {}, removeEventListener() {}, dispatchEvent() { return true; } };
  const self = this; addTimer(() => { if (typeof stub.onfinish === 'function') try { stub.onfinish({ target: stub }); } catch (e) {} }, 0, [], -1);
  return stub;
};
if (typeof Element !== 'undefined' && !Element.prototype.getAnimations) Element.prototype.getAnimations = () => [];

g.XMLHttpRequest = class extends EventTarget {
  constructor() { super(); this.readyState = 0; this.status = 0; this.responseText = ''; this.response = ''; this.responseURL = ''; this.statusText = ''; this.timeout = 0; this.withCredentials = false; this.responseType = ''; this.upload = new EventTarget(); this._h = {}; this._job = 0; }
  __key() { return 'x' + (this._id || (this._id = timerId++)); }
  open(m, u) { this._m = m; this._u = u; this.readyState = 1; this._fire('readystatechange'); }
  setRequestHeader(k, v) { this._h[k] = v; } getResponseHeader(k) { return k.toLowerCase() === 'content-type' ? this._type || null : null; } getAllResponseHeaders() { return this._type ? 'content-type: ' + this._type + '\r\n' : ''; } overrideMimeType() {}
  abort() { this._aborted = true; if (this._job && fetches.delete(this._job)) try { __fabort(this._job); } catch (e) {} this.readyState = 0; this._fire('abort'); this._fire('loadend'); }
  _fire(t) { const ev = new Event(t); ev.target = this; const h = this['on' + t]; if (h) try { h.call(this, ev); } catch (e) { report(e); } for (const x of (listeners.get(this) || []).filter(x => x.type === t)) try { x.fn.call(this, ev); } catch (e) { report(e); } }
  _complete(r) {
    const bytes = b64ToBytes(r.body);
    this._type = r.type; this.status = r.status; this.statusText = r.status === 200 ? 'OK' : ''; this.responseURL = r.url;
    this.readyState = 2; this._fire('readystatechange');
    this.readyState = 3; this._fire('readystatechange');
    const text = new TextDecoder().decode(bytes);
    this.responseText = this.responseType === '' || this.responseType === 'text' ? text : '';
    if (this.responseType === 'json') { try { this.response = JSON.parse(text); } catch (e) { this.response = null; } }
    else if (this.responseType === 'arraybuffer') { const out = new Uint8Array(bytes.length); out.set(bytes); this.response = out.buffer; }
    else if (this.responseType === 'blob') { this.response = { size: bytes.length, type: r.type, text: () => Promise.resolve(text) }; }
    else this.response = text;
    this.readyState = 4; this._fire('readystatechange');
    if (this.status) { this._fire('load'); } else this._fire('error');
    this._fire('loadend');
  }
  send(body) {
    if (this._aborted) return;
    let b64 = '';
    if (body != null) b64 = bytesToB64(new TextEncoder().encode(typeof body === 'string' ? body : String(body)));
    let id = -1;
    try { id = __fstart(String(this._m || 'GET').toUpperCase(), this._u, headerLines(this._h), b64); } catch (e) { id = -1; }
    if (id < 0) { this._job = 0; addTimer(() => { if (!this._aborted) { this._fire('error'); this._fire('loadend'); } }, 0, [], -1); return; }
    this._job = id;
    track(id, { done: r => { this._job = 0; if (!this._aborted) this._complete(r); }, fail: () => { this._job = 0; if (!this._aborted) { this._fire('error'); this._fire('loadend'); } } });
  }
};
g.FormData = class { constructor(form) { this.p = []; if (form && form.elements) for (const e of form.elements) if (e.name && !e.disabled) { const t = e.type; if ((t === 'checkbox' || t === 'radio') && !e.checked) continue; this.p.push([e.name, e.value]); } } append(k, v) { this.p.push([k, String(v)]); } get(k) { const e = this.p.find(x => x[0] === k); return e ? e[1] : null; } has(k) { return this.p.some(x => x[0] === k); } set(k, v) { this.p = this.p.filter(x => x[0] !== k); this.p.push([k, String(v)]); } entries() { return this.p[Symbol.iterator](); } toString() { return new URLSearchParams(this.p).toString(); } };

// ---- console and lifecycle --------------------------------------------------------------
const fmt = a => a.map(x => { try { return typeof x === 'object' && x !== null ? (x instanceof Error ? String(x.stack || x) : JSON.stringify(x)) : String(x); } catch (e) { return String(x); } }).join(' ');
g.console = { log: (...a) => __log('log', fmt(a)), info: (...a) => __log('info', fmt(a)), warn: (...a) => __log('warn', fmt(a)), error: (...a) => __log('error', fmt(a)), debug: () => {}, trace: () => {}, table: () => {}, group() {}, groupEnd() {}, groupCollapsed() {}, time() {}, timeEnd() {}, assert() {}, dir() {}, count() {}, clear() {} };
g.addEventListener('error', () => {});
g.onerror = null;
g.__resetDocument = () => { readyState = 'loading'; };
g.__fireLoad = () => { readyState = 'interactive'; dispatch(document, new Event('readystatechange')); dispatch(document, new Event('DOMContentLoaded', { bubbles: true })); readyState = 'complete'; dispatch(document, new Event('readystatechange')); dispatch(win, new Event('load')); if (typeof g.onload === 'function') try { g.onload(new Event('load')); } catch (e) { report(e); } };
})(globalThis);
