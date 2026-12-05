//! A flat arena DOM: nodes refer to each other by index, so there is no `Rc`, no `RefCell` and no
//! unsafe code. Removed nodes stay in the arena as detached tombstones, which keeps every `NodeId`
//! stable for the life of the page (scripts hold ids across mutations).
//!
//! Every mutation bumps `generation` and appends to the `touched` log. The page turns that log into
//! style and layout invalidation, so a script that changes one class does not restyle the world.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub type NodeId = usize;

pub enum NodeKind {
    Document,
    /// A `DocumentFragment` or `<template>` content: never rendered, children move out on insertion.
    Fragment,
    Element { tag: String, attrs: Vec<(String, String)> },
    Text(String),
    Comment(String),
}

pub struct Node {
    pub kind: NodeKind,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
}

/// An event listener registered by a script. The engine never calls it; `handle` is whatever
/// the embedder needs to find the function again.
#[derive(Clone, Debug, PartialEq)]
pub struct Listener {
    pub event: String,
    pub capture: bool,
    pub once: bool,
    pub passive: bool,
    pub handle: u64,
}

/// What a mutation touched, for incremental restyling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Touch {
    /// An attribute changed on the element (class, id, style and so on).
    Attr(NodeId),
    /// Children were added to or removed from the node.
    Children(NodeId),
    /// A text node's characters changed.
    Text(NodeId),
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum DomError {
    /// The insertion would make a node its own ancestor, or put a child under a text node.
    Hierarchy,
    /// The reference node is not a child of the parent.
    NotFound,
}

pub struct Dom {
    pub nodes: Vec<Node>,
    /// Slots whose nodes were removed and recycled, oldest first. Reuse prefers these over
    /// growing the arena: a page that churns elements would otherwise leak a slot per removal
    /// until the process died. Reuse means a stale `NodeId` can alias a newer node - accepted,
    /// because death by memory exhaustion is worse; fifo ordering maximises the aliasing window.
    free: alloc::collections::VecDeque<usize>,
    /// Bumped by every mutation; anything cached against the DOM compares this.
    pub generation: u64,
    /// Mutations since the page last refreshed. Cleared by `take_touched`.
    touched: Vec<Touch>,
    /// True once `touched` overflowed: treat the whole tree as changed.
    overflowed: bool,
    listeners: BTreeMap<NodeId, Vec<Listener>>,
    /// Form controls whose `value` was set by the user or a script, overriding the attribute.
    values: BTreeMap<NodeId, String>,
    /// Form controls whose checkedness was set by the user or a script.
    checks: BTreeMap<NodeId, bool>,
    /// The document had no (or a legacy) doctype.
    pub quirks: bool,
}

pub const ROOT: NodeId = 0;

/// More touched entries than this collapse into a whole-tree invalidation.
const MAX_TOUCHED: usize = 4096;

impl Dom {
    pub fn new() -> Dom {
        Dom {
            nodes: alloc::vec![Node { kind: NodeKind::Document, parent: None, children: Vec::new() }],
            free: alloc::collections::VecDeque::new(),
            generation: 0,
            touched: Vec::new(),
            overflowed: false,
            listeners: BTreeMap::new(),
            values: BTreeMap::new(),
            checks: BTreeMap::new(),
            quirks: false,
        }
    }

    fn touch(&mut self, touch: Touch) {
        self.generation += 1;
        if self.touched.len() >= MAX_TOUCHED {
            self.overflowed = true;
            self.touched.clear();
        } else if !self.overflowed {
            self.touched.push(touch);
        }
    }

    /// The mutation log since the last call, or `None` if too much changed to track.
    pub fn take_touched(&mut self) -> Option<Vec<Touch>> {
        let overflowed = core::mem::take(&mut self.overflowed);
        let log = core::mem::take(&mut self.touched);
        if overflowed { None } else { Some(log) }
    }

    pub fn has_pending_changes(&self) -> bool {
        self.overflowed || !self.touched.is_empty()
    }

    /// Arena slots in use, including detached tombstones: the number that never shrinks today.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    // ---- creation --------------------------------------------------------------------------

    /// Creates a node that is not in the tree.
    pub fn create(&mut self, kind: NodeKind) -> NodeId {
        if let Some(id) = self.free.pop_front() {
            self.nodes[id] = Node { kind, parent: None, children: Vec::new() };
            return id;
        }
        let id = self.nodes.len();
        self.nodes.push(Node { kind, parent: None, children: Vec::new() });
        id
    }

    /// Recycles a detached subtree: every descendant slot goes on the free list after its
    /// listeners and form state are dropped, so a removed branch costs nothing permanent.
    /// The caller must already have cut the subtree off its parent.
    fn recycle_subtree(&mut self, id: NodeId) {
        let mut stack = alloc::vec![id];
        while let Some(n) = stack.pop() {
            if n == ROOT {
                continue;
            }
            for &child in &self.nodes[n].children {
                stack.push(child);
            }
            self.nodes[n].children = Vec::new();
            self.nodes[n].parent = None;
            self.nodes[n].kind = NodeKind::Comment(String::new());
            self.listeners.remove(&n);
            self.values.remove(&n);
            self.checks.remove(&n);
            self.free.push_back(n);
        }
    }

    pub fn create_element(&mut self, tag: &str) -> NodeId {
        self.create(NodeKind::Element { tag: tag.to_ascii_lowercase(), attrs: Vec::new() })
    }

    pub fn create_text(&mut self, text: &str) -> NodeId {
        self.create(NodeKind::Text(text.to_string()))
    }

    /// Creates a node and appends it to `parent` (the parser's fast path: no touch is logged).
    pub fn add(&mut self, parent: NodeId, kind: NodeKind) -> NodeId {
        let id = if let Some(id) = self.free.pop_front() {
            self.nodes[id] = Node { kind, parent: Some(parent), children: Vec::new() };
            id
        } else {
            let id = self.nodes.len();
            self.nodes.push(Node { kind, parent: Some(parent), children: Vec::new() });
            id
        };
        self.nodes[parent].children.push(id);
        id
    }

    // ---- reading ---------------------------------------------------------------------------

    pub fn tag(&self, id: NodeId) -> Option<&str> {
        match &self.nodes[id].kind {
            NodeKind::Element { tag, .. } => Some(tag),
            _ => None,
        }
    }

    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        match &self.nodes[id].kind {
            NodeKind::Element { attrs, .. } => attrs.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()),
            _ => None,
        }
    }

    pub fn attrs(&self, id: NodeId) -> &[(String, String)] {
        match &self.nodes[id].kind {
            NodeKind::Element { attrs, .. } => attrs,
            _ => &[],
        }
    }

    pub fn has_attr(&self, id: NodeId, name: &str) -> bool {
        self.attr(id, name).is_some()
    }

    pub fn text(&self, id: NodeId) -> Option<&str> {
        match &self.nodes[id].kind {
            NodeKind::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn is_element(&self, id: NodeId) -> bool {
        matches!(self.nodes[id].kind, NodeKind::Element { .. })
    }

    pub fn is_text(&self, id: NodeId) -> bool {
        matches!(self.nodes[id].kind, NodeKind::Text(_))
    }

    /// All text below a node, concatenated.
    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.collect_text(id, &mut out);
        out
    }

    fn collect_text(&self, id: NodeId, out: &mut String) {
        match &self.nodes[id].kind {
            NodeKind::Text(text) => out.push_str(text),
            NodeKind::Comment(_) => {}
            _ => {
                for &child in &self.nodes[id].children {
                    self.collect_text(child, out);
                }
            }
        }
    }

    pub fn first_child(&self, id: NodeId) -> Option<NodeId> {
        self.nodes[id].children.first().copied()
    }

    pub fn last_child(&self, id: NodeId) -> Option<NodeId> {
        self.nodes[id].children.last().copied()
    }

    pub fn index_in_parent(&self, id: NodeId) -> Option<usize> {
        let parent = self.nodes[id].parent?;
        self.nodes[parent].children.iter().position(|&c| c == id)
    }

    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        let parent = self.nodes[id].parent?;
        let at = self.index_in_parent(id)?;
        self.nodes[parent].children.get(at + 1).copied()
    }

    pub fn prev_sibling(&self, id: NodeId) -> Option<NodeId> {
        let parent = self.nodes[id].parent?;
        let at = self.index_in_parent(id)?;
        at.checked_sub(1).map(|at| self.nodes[parent].children[at])
    }

    /// True if `ancestor` is `node` or contains it.
    /// The deepest node that contains both `a` and `b`.
    pub fn common_ancestor(&self, a: NodeId, b: NodeId) -> Option<NodeId> {
        let mut chain: Vec<NodeId> = Vec::new();
        let mut up = Some(a);
        while let Some(n) = up {
            chain.push(n);
            up = self.nodes[n].parent;
        }
        let mut up = Some(b);
        while let Some(n) = up {
            if chain.contains(&n) {
                return Some(n);
            }
            up = self.nodes[n].parent;
        }
        None
    }

    pub fn contains(&self, ancestor: NodeId, node: NodeId) -> bool {
        let mut up = Some(node);
        while let Some(id) = up {
            if id == ancestor {
                return true;
            }
            up = self.nodes[id].parent;
        }
        false
    }

    /// True if the node is in the document (reaches the root through parents).
    pub fn is_connected(&self, id: NodeId) -> bool {
        self.contains(ROOT, id)
    }

    /// Every node below `root` (not including it) in document order.
    pub fn descendants(&self, root: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack: Vec<NodeId> = self.nodes[root].children.iter().rev().copied().collect();
        while let Some(id) = stack.pop() {
            out.push(id);
            stack.extend(self.nodes[id].children.iter().rev().copied());
        }
        out
    }

    /// The first element with this tag, in document order.
    pub fn find(&self, tag: &str) -> Option<NodeId> {
        let mut stack: Vec<NodeId> = alloc::vec![ROOT];
        while let Some(id) = stack.pop() {
            if self.tag(id) == Some(tag) {
                return Some(id);
            }
            stack.extend(self.nodes[id].children.iter().rev().copied());
        }
        None
    }

    /// Every element with this tag, in document order.
    pub fn find_all(&self, tag: &str) -> Vec<NodeId> {
        self.descendants(ROOT).into_iter().filter(|&id| self.tag(id) == Some(tag)).collect()
    }

    pub fn element_children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.nodes[id].children.iter().copied().filter(|&child| self.is_element(child))
    }

    pub fn get_element_by_id(&self, id: &str) -> Option<NodeId> {
        if id.is_empty() {
            return None;
        }
        self.descendants(ROOT).into_iter().find(|&node| self.attr(node, "id") == Some(id))
    }

    pub fn elements_by_tag(&self, root: NodeId, tag: &str) -> Vec<NodeId> {
        let any = tag == "*";
        let tag = tag.to_ascii_lowercase();
        self.descendants(root).into_iter().filter(|&id| self.is_element(id) && (any || self.tag(id) == Some(tag.as_str()))).collect()
    }

    pub fn elements_by_class(&self, root: NodeId, classes: &str) -> Vec<NodeId> {
        let wanted: Vec<&str> = classes.split_ascii_whitespace().collect();
        if wanted.is_empty() {
            return Vec::new();
        }
        self.descendants(root)
            .into_iter()
            .filter(|&id| {
                let have = self.attr(id, "class").unwrap_or("");
                self.is_element(id) && wanted.iter().all(|w| have.split_ascii_whitespace().any(|h| h == *w))
            })
            .collect()
    }

    // ---- structure -------------------------------------------------------------------------

    fn detach(&mut self, child: NodeId) {
        if let Some(parent) = self.nodes[child].parent.take() {
            self.nodes[parent].children.retain(|&c| c != child);
            self.touch(Touch::Children(parent));
        }
    }

    fn check_insert(&self, parent: NodeId, child: NodeId) -> Result<(), DomError> {
        if matches!(self.nodes[parent].kind, NodeKind::Text(_) | NodeKind::Comment(_)) || self.contains(child, parent) || child == ROOT {
            return Err(DomError::Hierarchy);
        }
        Ok(())
    }

    /// Appends `child` to `parent`, moving it out of its old parent. A fragment's children move in
    /// its place and the fragment is left empty.
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), DomError> {
        self.insert_before(parent, child, None)
    }

    pub fn insert_before(&mut self, parent: NodeId, child: NodeId, reference: Option<NodeId>) -> Result<(), DomError> {
        self.check_insert(parent, child)?;
        if let Some(reference) = reference {
            if self.nodes[reference].parent != Some(parent) {
                return Err(DomError::NotFound);
            }
            if reference == child {
                return Ok(());
            }
        }
        let moving: Vec<NodeId> = if matches!(self.nodes[child].kind, NodeKind::Fragment) { core::mem::take(&mut self.nodes[child].children) } else { alloc::vec![child] };
        for &id in &moving {
            if matches!(self.nodes[child].kind, NodeKind::Fragment) {
                self.nodes[id].parent = None;
            } else {
                self.detach(id);
            }
        }
        let at = match reference {
            Some(reference) => self.nodes[parent].children.iter().position(|&c| c == reference).unwrap_or(self.nodes[parent].children.len()),
            None => self.nodes[parent].children.len(),
        };
        for (offset, &id) in moving.iter().enumerate() {
            self.nodes[id].parent = Some(parent);
            self.nodes[parent].children.insert(at + offset, id);
        }
        self.touch(Touch::Children(parent));
        Ok(())
    }

    /// Removes the node from its parent. The subtree's slots are recycled: holding a `NodeId`
    /// into it still reads a valid slot, but the slot may be reused by later creations.
    pub fn remove_child(&mut self, child: NodeId) {
        if child == ROOT || self.nodes[child].parent.is_none() {
            return;
        }
        self.detach(child);
        self.recycle_subtree(child);
    }

    pub fn replace_child(&mut self, parent: NodeId, new: NodeId, old: NodeId) -> Result<(), DomError> {
        if self.nodes[old].parent != Some(parent) {
            return Err(DomError::NotFound);
        }
        let next = self.next_sibling(old);
        self.insert_before(parent, new, next.filter(|&n| n != new))?;
        self.detach(old);
        self.recycle_subtree(old);
        Ok(())
    }

    /// Copies a node (and its subtree when `deep`) into a new detached node.
    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> NodeId {
        let kind = match &self.nodes[id].kind {
            NodeKind::Document => NodeKind::Fragment,
            NodeKind::Fragment => NodeKind::Fragment,
            NodeKind::Element { tag, attrs } => NodeKind::Element { tag: tag.clone(), attrs: attrs.clone() },
            NodeKind::Text(text) => NodeKind::Text(text.clone()),
            NodeKind::Comment(text) => NodeKind::Comment(text.clone()),
        };
        let copy = self.create(kind);
        if let Some(value) = self.values.get(&id).cloned() {
            self.values.insert(copy, value);
        }
        if let Some(checked) = self.checks.get(&id).copied() {
            self.checks.insert(copy, checked);
        }
        if deep {
            let children = self.nodes[id].children.clone();
            for child in children {
                let child_copy = self.clone_node(child, true);
                self.nodes[child_copy].parent = Some(copy);
                self.nodes[copy].children.push(child_copy);
            }
        }
        copy
    }

    /// Deep-copies a node of another document into this one (detached) and returns the copy.
    pub fn import(&mut self, other: &Dom, id: NodeId) -> NodeId {
        let kind = match &other.nodes[id].kind {
            NodeKind::Document | NodeKind::Fragment => NodeKind::Fragment,
            NodeKind::Element { tag, attrs } => NodeKind::Element { tag: tag.clone(), attrs: attrs.clone() },
            NodeKind::Text(text) => NodeKind::Text(text.clone()),
            NodeKind::Comment(text) => NodeKind::Comment(text.clone()),
        };
        let copy = self.create(kind);
        for &child in &other.nodes[id].children {
            let child_copy = self.import(other, child);
            self.nodes[child_copy].parent = Some(copy);
            self.nodes[copy].children.push(child_copy);
        }
        copy
    }

    /// Parses `html` as the content of the element and replaces its children with the result.
    pub fn set_inner_html(&mut self, id: NodeId, html: &str, options: &crate::html::ParseOptions) {
        let context = self.tag(id).unwrap_or("div").to_string();
        if matches!(context.as_str(), "script" | "style" | "textarea" | "title" | "xmp" | "iframe" | "noembed" | "noframes") {
            self.set_text_content(id, html);
            return;
        }
        let scratch = crate::html::parse_fragment(html, &context, options);
        let old = core::mem::take(&mut self.nodes[id].children);
        for child in old {
            self.nodes[child].parent = None;
            self.recycle_subtree(child);
        }
        let incoming = self.import(&scratch, ROOT);
        let moving = core::mem::take(&mut self.nodes[incoming].children);
        for child in moving {
            self.nodes[child].parent = Some(id);
            self.nodes[id].children.push(child);
        }
        self.touch(Touch::Children(id));
    }

    /// `insertAdjacentHTML`: `position` is `beforebegin`, `afterbegin`, `beforeend` or `afterend`.
    pub fn insert_adjacent_html(&mut self, id: NodeId, position: &str, html: &str, options: &crate::html::ParseOptions) -> Result<(), DomError> {
        let context = match position {
            "beforebegin" | "afterend" => self.nodes[id].parent.and_then(|p| self.tag(p)).unwrap_or("div").to_string(),
            _ => self.tag(id).unwrap_or("div").to_string(),
        };
        let scratch = crate::html::parse_fragment(html, &context, options);
        let fragment = self.import(&scratch, ROOT);
        match position {
            "beforebegin" => {
                let parent = self.nodes[id].parent.ok_or(DomError::Hierarchy)?;
                self.insert_before(parent, fragment, Some(id))
            }
            "afterend" => {
                let parent = self.nodes[id].parent.ok_or(DomError::Hierarchy)?;
                let next = self.next_sibling(id);
                self.insert_before(parent, fragment, next)
            }
            "afterbegin" => {
                let first = self.first_child(id);
                self.insert_before(id, fragment, first)
            }
            _ => self.append_child(id, fragment),
        }
    }

    /// The content fragment of a `<template>`.
    pub fn template_content(&self, id: NodeId) -> Option<NodeId> {
        self.nodes[id].children.iter().copied().find(|&c| matches!(self.nodes[c].kind, NodeKind::Fragment))
    }

    // ---- attributes and text ---------------------------------------------------------------

    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) {
        let name = name.to_ascii_lowercase();
        if let NodeKind::Element { attrs, .. } = &mut self.nodes[id].kind {
            match attrs.iter_mut().find(|(key, _)| *key == name) {
                Some((_, existing)) => {
                    if existing == value {
                        return;
                    }
                    *existing = value.to_string();
                }
                None => attrs.push((name, value.to_string())),
            }
            self.touch(Touch::Attr(id));
        }
    }

    pub fn remove_attr(&mut self, id: NodeId, name: &str) {
        let name = name.to_ascii_lowercase();
        if let NodeKind::Element { attrs, .. } = &mut self.nodes[id].kind {
            let before = attrs.len();
            attrs.retain(|(key, _)| *key != name);
            if attrs.len() != before {
                self.touch(Touch::Attr(id));
            }
        }
    }

    /// Replaces the children of an element with one text node (or none for an empty string).
    pub fn set_text_content(&mut self, id: NodeId, text: &str) {
        if let NodeKind::Text(existing) | NodeKind::Comment(existing) = &mut self.nodes[id].kind {
            *existing = text.to_string();
            self.touch(Touch::Text(id));
            return;
        }
        let old = core::mem::take(&mut self.nodes[id].children);
        for child in old {
            self.nodes[child].parent = None;
            self.recycle_subtree(child);
        }
        if !text.is_empty() {
            let node = self.create_text(text);
            self.nodes[node].parent = Some(id);
            self.nodes[id].children.push(node);
        }
        self.touch(Touch::Children(id));
    }

    pub fn class_list(&self, id: NodeId) -> Vec<&str> {
        self.attr(id, "class").unwrap_or("").split_ascii_whitespace().collect()
    }

    // ---- serialization ---------------------------------------------------------------------

    /// The markup of the node's children.
    pub fn inner_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        let raw = matches!(self.tag(id), Some("script" | "style" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext"));
        for &child in &self.nodes[id].children {
            self.serialize(child, raw, &mut out);
        }
        out
    }

    /// The markup of the node itself and everything in it.
    pub fn outer_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.serialize(id, false, &mut out);
        out
    }

    fn serialize(&self, id: NodeId, raw_parent: bool, out: &mut String) {
        match &self.nodes[id].kind {
            NodeKind::Text(text) => {
                if raw_parent {
                    out.push_str(text);
                } else {
                    escape_into(text, false, out);
                }
            }
            NodeKind::Comment(text) => {
                out.push_str("<!--");
                out.push_str(text);
                out.push_str("-->");
            }
            NodeKind::Document | NodeKind::Fragment => {
                for &child in &self.nodes[id].children {
                    self.serialize(child, false, out);
                }
            }
            NodeKind::Element { tag, attrs } => {
                out.push('<');
                out.push_str(tag);
                for (name, value) in attrs {
                    out.push(' ');
                    out.push_str(name);
                    out.push_str("=\"");
                    escape_into(value, true, out);
                    out.push('"');
                }
                out.push('>');
                if crate::html::is_void(tag) {
                    return;
                }
                let raw = matches!(tag.as_str(), "script" | "style" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext");
                for &child in &self.nodes[id].children {
                    self.serialize(child, raw, out);
                }
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
        }
    }

    // ---- listeners -------------------------------------------------------------------------

    pub fn add_listener(&mut self, node: NodeId, listener: Listener) {
        let list = self.listeners.entry(node).or_default();
        if !list.iter().any(|l| l.event == listener.event && l.capture == listener.capture && l.handle == listener.handle) {
            list.push(listener);
        }
    }

    pub fn remove_listener(&mut self, node: NodeId, event: &str, capture: bool, handle: u64) {
        if let Some(list) = self.listeners.get_mut(&node) {
            list.retain(|l| !(l.event == event && l.capture == capture && l.handle == handle));
        }
    }

    /// The listeners on `node` for `event`, in registration order.
    pub fn listeners(&self, node: NodeId, event: &str) -> Vec<Listener> {
        self.listeners.get(&node).map(|list| list.iter().filter(|l| l.event == event).cloned().collect()).unwrap_or_default()
    }

    pub fn has_listener(&self, node: NodeId, event: &str) -> bool {
        self.listeners.get(&node).is_some_and(|list| list.iter().any(|l| l.event == event))
    }

    /// True if any node has a listener for this event (lets the shell skip hit-testing).
    pub fn any_listener(&self, event: &str) -> bool {
        self.listeners.values().any(|list| list.iter().any(|l| l.event == event))
    }

    /// The nodes an event passes through, from the target up to the root (target first).
    pub fn event_path(&self, target: NodeId) -> Vec<NodeId> {
        let mut path = Vec::new();
        let mut up = Some(target);
        while let Some(id) = up {
            path.push(id);
            up = self.nodes[id].parent;
        }
        path
    }

    // ---- form state ------------------------------------------------------------------------

    /// The current value of an `input`, `textarea` or `select`.
    pub fn value(&self, id: NodeId) -> String {
        if let Some(value) = self.values.get(&id) {
            return value.clone();
        }
        match self.tag(id) {
            Some("textarea") => self.text_content(id),
            Some("select") => self.selected_option(id).map(|option| self.option_value(option)).unwrap_or_default(),
            _ => self.attr(id, "value").unwrap_or("").to_string(),
        }
    }

    pub fn set_value(&mut self, id: NodeId, value: &str) {
        if self.tag(id) == Some("select") {
            let options = self.options(id);
            for option in options {
                let selected = self.option_value(option) == value;
                self.checks.insert(option, selected);
            }
        } else {
            self.values.insert(id, value.to_string());
        }
        self.touch(Touch::Attr(id));
    }

    pub fn has_value_override(&self, id: NodeId) -> bool {
        self.values.contains_key(&id)
    }

    /// Whether a checkbox or radio is checked, or an option selected.
    pub fn checked(&self, id: NodeId) -> bool {
        self.checks.get(&id).copied().unwrap_or_else(|| self.has_attr(id, if self.tag(id) == Some("option") { "selected" } else { "checked" }))
    }

    pub fn set_checked(&mut self, id: NodeId, checked: bool) {
        self.checks.insert(id, checked);
        if checked && self.tag(id) == Some("input") && self.attr(id, "type").is_some_and(|t| t.eq_ignore_ascii_case("radio")) {
            self.uncheck_radio_group(id);
        }
        self.touch(Touch::Attr(id));
    }

    fn uncheck_radio_group(&mut self, id: NodeId) {
        let name = self.attr(id, "name").unwrap_or("").to_string();
        if name.is_empty() {
            return;
        }
        let form = self.form_of(id);
        for other in self.descendants(ROOT) {
            if other != id
                && self.tag(other) == Some("input")
                && self.attr(other, "type").is_some_and(|t| t.eq_ignore_ascii_case("radio"))
                && self.attr(other, "name") == Some(name.as_str())
                && self.form_of(other) == form
            {
                self.checks.insert(other, false);
            }
        }
    }

    /// The `form` a control belongs to: the `form` attribute's id, else the nearest ancestor form.
    pub fn form_of(&self, id: NodeId) -> Option<NodeId> {
        if let Some(form_id) = self.attr(id, "form") {
            return self.get_element_by_id(form_id).filter(|&f| self.tag(f) == Some("form"));
        }
        let mut up = self.nodes[id].parent;
        while let Some(node) = up {
            if self.tag(node) == Some("form") {
                return Some(node);
            }
            up = self.nodes[node].parent;
        }
        None
    }

    /// The `option` elements of a `select`, including those inside `optgroup`.
    pub fn options(&self, select: NodeId) -> Vec<NodeId> {
        self.descendants(select).into_iter().filter(|&id| self.tag(id) == Some("option")).collect()
    }

    pub fn option_value(&self, option: NodeId) -> String {
        match self.attr(option, "value") {
            Some(value) => value.to_string(),
            None => self.text_content(option).split_whitespace().collect::<Vec<_>>().join(" "),
        }
    }

    pub fn option_label(&self, option: NodeId) -> String {
        match self.attr(option, "label") {
            Some(label) if !label.is_empty() => label.to_string(),
            _ => self.text_content(option).split_whitespace().collect::<Vec<_>>().join(" "),
        }
    }

    /// The selected option of a `select`: the last one marked selected, else the first.
    pub fn selected_option(&self, select: NodeId) -> Option<NodeId> {
        let options = self.options(select);
        options.iter().rev().copied().find(|&o| self.checked(o)).or_else(|| options.first().copied())
    }

    pub fn select_option(&mut self, select: NodeId, chosen: NodeId) {
        for option in self.options(select) {
            self.checks.insert(option, option == chosen);
        }
        self.touch(Touch::Attr(select));
    }

    /// The name/value pairs a form submits, in tree order (successful controls only).
    pub fn form_data(&self, form: NodeId, submitter: Option<NodeId>) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for id in self.descendants(ROOT) {
            let Some(tag) = self.tag(id) else { continue };
            if !matches!(tag, "input" | "textarea" | "select" | "button") || self.form_of(id) != Some(form) || self.has_attr(id, "disabled") {
                continue;
            }
            let name = match self.attr(id, "name") {
                Some(name) if !name.is_empty() => name.to_string(),
                _ => continue,
            };
            match tag {
                "input" => {
                    let kind = self.attr(id, "type").unwrap_or("text").to_ascii_lowercase();
                    match kind.as_str() {
                        "checkbox" | "radio" => {
                            if self.checked(id) {
                                out.push((name, self.attr(id, "value").unwrap_or("on").to_string()));
                            }
                        }
                        "submit" | "image" | "button" | "reset" | "file" => {
                            if Some(id) == submitter && kind != "button" && kind != "reset" {
                                out.push((name, self.attr(id, "value").unwrap_or("").to_string()));
                            }
                        }
                        _ => out.push((name, self.value(id))),
                    }
                }
                "textarea" => out.push((name, self.value(id))),
                "select" => {
                    if let Some(option) = self.selected_option(id) {
                        out.push((name, self.option_value(option)));
                    }
                }
                _ => {
                    if Some(id) == submitter && self.attr(id, "type").map_or(true, |t| t.eq_ignore_ascii_case("submit")) {
                        out.push((name, self.attr(id, "value").unwrap_or("").to_string()));
                    }
                }
            }
        }
        out
    }
}

fn escape_into(text: &str, attribute: bool, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '"' if attribute => out.push_str("&quot;"),
            '<' if !attribute => out.push_str("&lt;"),
            '>' if !attribute => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

/// Percent-encodes a form component the way `application/x-www-form-urlencoded` does.
pub fn url_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push(char::from_digit((byte >> 4) as u32, 16).unwrap().to_ascii_uppercase());
                out.push(char::from_digit((byte & 15) as u32, 16).unwrap().to_ascii_uppercase());
            }
        }
    }
    out
}

/// Serializes pairs as `a=1&b=2`.
pub fn encode_pairs(pairs: &[(String, String)]) -> String {
    pairs.iter().map(|(k, v)| alloc::format!("{}={}", url_encode(k), url_encode(v))).collect::<Vec<_>>().join("&")
}

impl Default for Dom {
    fn default() -> Self {
        Dom::new()
    }
}
