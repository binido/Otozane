//! Minimal pure-Rust Turtle (`.ttl`) parser and RDF graph for LV2 metadata.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
pub const RDF_FIRST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#first";
pub const RDF_REST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#rest";
pub const RDF_NIL: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#nil";
pub const XSD_INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";
pub const XSD_DECIMAL: &str = "http://www.w3.org/2001/XMLSchema#decimal";
pub const XSD_DOUBLE: &str = "http://www.w3.org/2001/XMLSchema#double";
pub const XSD_BOOLEAN: &str = "http://www.w3.org/2001/XMLSchema#boolean";

const MAX_TTL_BYTES: u64 = 8 * 1024 * 1024;
const MAX_NESTING: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Term {
    Iri(String),
    Blank(String),
    Literal {
        value: String,
        datatype: Option<String>,
        lang: Option<String>,
    },
}

impl Term {
    pub fn as_iri(&self) -> Option<&str> {
        match self {
            Term::Iri(iri) => Some(iri),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Term::Literal { value, .. } => Some(value),
            _ => None,
        }
    }

    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Term::Literal { value, .. } => {
                value.trim().parse::<f32>().ok().filter(|v| v.is_finite())
            }
            _ => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Term::Literal { value, .. } => value.trim().parse::<i32>().ok(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Triple {
    pub subject: Term,
    pub predicate: String,
    pub object: Term,
}

#[derive(Debug, Default)]
pub struct Graph {
    triples: Vec<Triple>,
    by_subject: HashMap<Term, Vec<usize>>,
    blank_counter: usize,
}

impl Graph {
    pub fn parse_file(&mut self, path: &Path) -> Result<(), String> {
        let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.len() > MAX_TTL_BYTES {
            return Err(format!(
                "{}: Turtle file exceeds 8 MiB limit",
                path.display()
            ));
        }
        let source =
            std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let base = path_to_file_uri(path);
        self.parse_str(&source, &base)
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse_str(&mut self, source: &str, base_uri: &str) -> Result<(), String> {
        let mut parser = Parser {
            src: source.as_bytes(),
            pos: 0,
            line: 1,
            base: base_uri.to_owned(),
            prefixes: HashMap::new(),
            blank_labels: HashMap::new(),
            graph: self,
            depth: 0,
        };
        parser.parse_document()
    }

    pub fn triples(&self) -> &[Triple] {
        &self.triples
    }

    fn insert(&mut self, triple: Triple) {
        // Preserve document order across the manifest and all referenced files.
        self.by_subject
            .entry(triple.subject.clone())
            .or_default()
            .push(self.triples.len());
        self.triples.push(triple);
    }

    fn properties(&self, subject: &Term) -> impl Iterator<Item = &Triple> {
        self.by_subject
            .get(subject)
            .into_iter()
            .flatten()
            .map(|&i| &self.triples[i])
    }

    pub fn objects(&self, subject: &Term, predicate: &str) -> Vec<&Term> {
        self.properties(subject)
            .filter(|t| t.predicate == predicate)
            .map(|t| &t.object)
            .collect()
    }

    pub fn object(&self, subject: &Term, predicate: &str) -> Option<&Term> {
        self.properties(subject)
            .find(|t| t.predicate == predicate)
            .map(|t| &t.object)
    }

    pub fn has_triple(&self, subject: &Term, predicate: &str, object: &Term) -> bool {
        self.properties(subject)
            .any(|t| t.predicate == predicate && &t.object == object)
    }

    /// Expands an RDF collection `(a b c)` or returns `[term]` if not a list.
    pub fn list_items<'a>(&'a self, head: &'a Term) -> Vec<&'a Term> {
        if head.as_iri() == Some(RDF_NIL) {
            return Vec::new();
        }
        if self.object(head, RDF_FIRST).is_none() {
            return vec![head];
        }
        let mut items = Vec::new();
        let mut current = head;
        let mut seen = HashSet::new();
        while current.as_iri() != Some(RDF_NIL) && seen.insert(current) {
            if let Some(first) = self.object(current, RDF_FIRST) {
                items.push(first);
            } else {
                break;
            }
            if let Some(rest) = self.object(current, RDF_REST) {
                current = rest;
            } else {
                break;
            }
        }
        items
    }

    fn fresh_blank(&mut self) -> Term {
        self.blank_counter += 1;
        Term::Blank(format!("_:b{}", self.blank_counter))
    }
}

pub fn path_to_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut out = String::from("file://");
    for byte in raw.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(*byte as char);
            }
            b => {
                out.push('%');
                out.push_str(&format!("{b:02X}"));
            }
        }
    }
    out
}

pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(rest.len());
    let raw = rest.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            let hex = std::str::from_utf8(&raw[i + 1..i + 3]).ok()?;
            if let Ok(b) = u8::from_str_radix(hex, 16) {
                bytes.push(b);
                i += 3;
                continue;
            }
        }
        bytes.push(raw[i]);
        i += 1;
    }
    let decoded = String::from_utf8(bytes).ok()?;
    Some(PathBuf::from(decoded))
}

fn resolve_iri(base: &str, rel: &str) -> String {
    if rel.is_empty() {
        return base.split('#').next().unwrap_or(base).to_owned();
    }
    if has_scheme(rel) {
        return rel.to_owned();
    }
    if rel.starts_with('#') {
        let doc = base.split('#').next().unwrap_or(base);
        return format!("{doc}{rel}");
    }
    if let Some(prefix_end) = base.find("://") {
        let after_scheme = &base[prefix_end + 3..];
        let scheme = &base[..prefix_end + 3];
        let doc = after_scheme.split('#').next().unwrap_or(after_scheme);
        let dir = match doc.rfind('/') {
            Some(idx) => &doc[..=idx],
            None => "/",
        };
        let combined = if rel.starts_with('/') {
            rel.to_owned()
        } else {
            format!("{dir}{rel}")
        };
        let normalized = normalize_path(&combined);
        return format!("{scheme}{normalized}");
    }
    rel.to_owned()
}

fn has_scheme(iri: &str) -> bool {
    let Some(colon) = iri.find(':') else {
        return false;
    };
    if colon == 0 {
        return false;
    }
    let scheme = &iri[..colon];
    scheme
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic())
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn normalize_path(path: &str) -> String {
    let trailing_slash = path == "."
        || path == ".."
        || path.ends_with('/')
        || path.ends_with("/.")
        || path.ends_with("/..");
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    let mut out = if path.starts_with('/') {
        format!("/{}", parts.join("/"))
    } else {
        parts.join("/")
    };
    if trailing_slash && !out.ends_with('/') {
        out.push('/');
    }
    out
}

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
    line: usize,
    base: String,
    prefixes: HashMap<String, String>,
    blank_labels: HashMap<String, Term>,
    graph: &'a mut Graph,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn err(&self, msg: impl std::fmt::Display) -> String {
        format!("line {}: {msg}", self.line)
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.src.get(self.pos).copied()?;
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
        }
        Some(b)
    }

    fn skip_ws_and_comments(&mut self) {
        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace() {
                self.bump();
            } else if b == b'#' {
                while let Some(c) = self.bump() {
                    if c == b'\n' {
                        break;
                    }
                }
            } else {
                break;
            }
        }
    }

    fn starts_with_ci(&self, kw: &[u8]) -> bool {
        let Some(slice) = self.src.get(self.pos..self.pos + kw.len()) else {
            return false;
        };
        if !slice.eq_ignore_ascii_case(kw) {
            return false;
        }
        self.src
            .get(self.pos + kw.len())
            .is_none_or(|b| b.is_ascii_whitespace() || *b == b'<')
    }

    fn parse_document(&mut self) -> Result<(), String> {
        // Skip optional UTF-8 BOM
        if self.src.starts_with(b"\xEF\xBB\xBF") {
            self.pos += 3;
        }
        loop {
            self.skip_ws_and_comments();
            if self.peek().is_none() {
                return Ok(());
            }
            if self.starts_with_ci(b"@prefix") {
                self.pos += 7;
                self.parse_prefix(true)?;
            } else if self.starts_with_ci(b"PREFIX") {
                self.pos += 6;
                self.parse_prefix(false)?;
            } else if self.starts_with_ci(b"@base") {
                self.pos += 5;
                self.parse_base(true)?;
            } else if self.starts_with_ci(b"BASE") {
                self.pos += 4;
                self.parse_base(false)?;
            } else {
                self.parse_triples()?;
            }
        }
    }

    fn parse_prefix(&mut self, require_dot: bool) -> Result<(), String> {
        self.skip_ws_and_comments();
        let prefix = self.read_prefix_label()?;
        self.skip_ws_and_comments();
        let iri = self.read_iri_ref()?;
        self.prefixes.insert(prefix, iri);
        if require_dot {
            self.expect_char(b'.')?;
        }
        Ok(())
    }

    fn parse_base(&mut self, require_dot: bool) -> Result<(), String> {
        self.skip_ws_and_comments();
        let iri = self.read_iri_ref()?;
        self.base = iri;
        if require_dot {
            self.expect_char(b'.')?;
        }
        Ok(())
    }

    fn expect_char(&mut self, expected: u8) -> Result<(), String> {
        self.skip_ws_and_comments();
        match self.bump() {
            Some(b) if b == expected => Ok(()),
            Some(b) => Err(self.err(format!(
                "expected '{}', found '{}'",
                expected as char, b as char
            ))),
            None => Err(self.err(format!("expected '{}', found EOF", expected as char))),
        }
    }

    fn parse_triples(&mut self) -> Result<(), String> {
        self.skip_ws_and_comments();
        if self.peek() == Some(b'[') {
            let subject = self.parse_blank_property_list()?;
            self.skip_ws_and_comments();
            if self.peek() == Some(b'.') {
                self.bump();
                return Ok(());
            }
            self.parse_predicate_object_list(&subject)?;
            self.expect_char(b'.')
        } else {
            let subject = self.parse_subject()?;
            self.parse_predicate_object_list(&subject)?;
            self.expect_char(b'.')
        }
    }

    fn parse_subject(&mut self) -> Result<Term, String> {
        self.skip_ws_and_comments();
        match self.peek() {
            Some(b'<') => Ok(Term::Iri(self.read_iri_ref()?)),
            Some(b'_') => self.read_blank_label(),
            Some(b'(') => self.parse_collection(),
            Some(_) => Ok(Term::Iri(self.read_prefixed_name()?)),
            None => Err(self.err("unexpected EOF while reading subject")),
        }
    }

    fn parse_predicate_object_list(&mut self, subject: &Term) -> Result<(), String> {
        loop {
            self.skip_ws_and_comments();
            if matches!(self.peek(), Some(b'.' | b']') | None) {
                break;
            }
            let predicate = self.parse_predicate()?;
            loop {
                let object = self.parse_object()?;
                self.graph.insert(Triple {
                    subject: subject.clone(),
                    predicate: predicate.clone(),
                    object,
                });
                self.skip_ws_and_comments();
                if self.peek() == Some(b',') {
                    self.bump();
                    continue;
                }
                break;
            }
            self.skip_ws_and_comments();
            if self.peek() != Some(b';') {
                break;
            }
            while self.peek() == Some(b';') {
                self.bump();
                self.skip_ws_and_comments();
            }
            if matches!(self.peek(), Some(b'.' | b']') | None) {
                break;
            }
        }
        Ok(())
    }

    fn parse_predicate(&mut self) -> Result<String, String> {
        self.skip_ws_and_comments();
        if self.peek() == Some(b'<') {
            return self.read_iri_ref();
        }
        if self.peek() == Some(b'a')
            && self.src.get(self.pos + 1).is_none_or(|b| {
                b.is_ascii_whitespace() || matches!(b, b'<' | b'[' | b'(' | b'"' | b'\'')
            })
        {
            self.bump();
            return Ok(RDF_TYPE.to_owned());
        }
        self.read_prefixed_name()
    }

    fn parse_object(&mut self) -> Result<Term, String> {
        self.skip_ws_and_comments();
        match self.peek() {
            Some(b'<') => Ok(Term::Iri(self.read_iri_ref()?)),
            Some(b'_') => self.read_blank_label(),
            Some(b'[') => self.parse_blank_property_list(),
            Some(b'(') => self.parse_collection(),
            Some(b'"' | b'\'') => self.read_string_literal(),
            Some(b'+' | b'-' | b'.' | b'0'..=b'9') => self.read_numeric_literal(),
            Some(_) => {
                if self.starts_with_keyword(b"true") {
                    self.pos += 4;
                    Ok(Term::Literal {
                        value: "true".into(),
                        datatype: Some(XSD_BOOLEAN.into()),
                        lang: None,
                    })
                } else if self.starts_with_keyword(b"false") {
                    self.pos += 5;
                    Ok(Term::Literal {
                        value: "false".into(),
                        datatype: Some(XSD_BOOLEAN.into()),
                        lang: None,
                    })
                } else {
                    Ok(Term::Iri(self.read_prefixed_name()?))
                }
            }
            None => Err(self.err("unexpected EOF while reading object")),
        }
    }

    fn starts_with_keyword(&self, kw: &[u8]) -> bool {
        let Some(slice) = self.src.get(self.pos..self.pos + kw.len()) else {
            return false;
        };
        if slice != kw {
            return false;
        }
        self.src.get(self.pos + kw.len()).is_none_or(|b| {
            b.is_ascii_whitespace() || matches!(b, b'.' | b';' | b',' | b']' | b')')
        })
    }

    fn parse_blank_property_list(&mut self) -> Result<Term, String> {
        if self.depth >= MAX_NESTING {
            return Err(self.err("maximum blank-node nesting depth exceeded"));
        }
        self.depth += 1;
        let res = (|| {
            self.expect_char(b'[')?;
            let node = self.graph.fresh_blank();
            self.skip_ws_and_comments();
            if self.peek() != Some(b']') {
                self.parse_predicate_object_list(&node)?;
            }
            self.expect_char(b']')?;
            Ok(node)
        })();
        self.depth -= 1;
        res
    }

    fn parse_collection(&mut self) -> Result<Term, String> {
        if self.depth >= MAX_NESTING {
            return Err(self.err("maximum collection nesting depth exceeded"));
        }
        self.depth += 1;
        let res = (|| {
            self.expect_char(b'(')?;
            let mut items = Vec::new();
            loop {
                self.skip_ws_and_comments();
                if self.peek() == Some(b')') {
                    self.bump();
                    break;
                }
                items.push(self.parse_object()?);
            }
            if items.is_empty() {
                return Ok(Term::Iri(RDF_NIL.into()));
            }
            let head = self.graph.fresh_blank();
            let mut cur = head.clone();
            let len = items.len();
            for (idx, item) in items.into_iter().enumerate() {
                self.graph.insert(Triple {
                    subject: cur.clone(),
                    predicate: RDF_FIRST.into(),
                    object: item,
                });
                let next = if idx + 1 == len {
                    Term::Iri(RDF_NIL.into())
                } else {
                    self.graph.fresh_blank()
                };
                self.graph.insert(Triple {
                    subject: cur,
                    predicate: RDF_REST.into(),
                    object: next.clone(),
                });
                cur = next;
            }
            Ok(head)
        })();
        self.depth -= 1;
        res
    }

    fn read_iri_ref(&mut self) -> Result<String, String> {
        self.expect_char(b'<')?;
        let mut raw = String::new();
        while let Some(b) = self.bump() {
            match b {
                b'>' => return Ok(resolve_iri(&self.base, &raw)),
                b'\\' => raw.push(self.read_unicode_escape()?),
                b'\n' | b'\r' => return Err(self.err("unterminated IRI reference")),
                _ => {
                    let ch = self.read_utf8_char(b)?;
                    raw.push(ch);
                }
            }
        }
        Err(self.err("unterminated IRI reference"))
    }

    fn read_prefix_label(&mut self) -> Result<String, String> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b == b':' {
                let label = std::str::from_utf8(&self.src[start..self.pos])
                    .map_err(|e| self.err(e))?
                    .to_owned();
                self.bump();
                return Ok(label);
            }
            if b.is_ascii_whitespace() {
                break;
            }
            self.bump();
        }
        Err(self.err("expected prefix label ending with ':'"))
    }

    fn read_prefixed_name(&mut self) -> Result<String, String> {
        let start = self.pos;
        let mut colon = None;
        while let Some(b) = self.peek() {
            if b == b':' && colon.is_none() {
                colon = Some(self.pos);
                self.bump();
                continue;
            }
            if b.is_ascii_whitespace()
                || matches!(
                    b,
                    b';' | b',' | b'[' | b']' | b'(' | b')' | b'<' | b'>' | b'"' | b'\'' | b'#'
                )
            {
                break;
            }
            // '.' is allowed inside PN_LOCAL, but not as the trailing statement terminator
            if b == b'.' {
                let next = self.src.get(self.pos + 1).copied();
                if next.is_none_or(|n| {
                    n.is_ascii_whitespace() || matches!(n, b';' | b',' | b']' | b')' | b'#')
                }) {
                    break;
                }
            }
            self.bump();
        }
        let Some(colon_pos) = colon else {
            let token = String::from_utf8_lossy(&self.src[start..self.pos]);
            return Err(self.err(format!("unexpected token '{token}'")));
        };
        let prefix = std::str::from_utf8(&self.src[start..colon_pos]).map_err(|e| self.err(e))?;
        let local =
            std::str::from_utf8(&self.src[colon_pos + 1..self.pos]).map_err(|e| self.err(e))?;
        let ns = self
            .prefixes
            .get(prefix)
            .ok_or_else(|| self.err(format!("unknown prefix '{prefix}:'")))?;
        Ok(format!("{ns}{local}"))
    }

    fn read_blank_label(&mut self) -> Result<Term, String> {
        if !self.src[self.pos..].starts_with(b"_:") {
            return Err(self.err("expected blank node '_:'"));
        }
        self.pos += 2;
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace() || matches!(b, b';' | b',' | b']' | b')' | b'<' | b'#') {
                break;
            }
            if b == b'.'
                && self.src.get(self.pos + 1).is_none_or(|n| {
                    n.is_ascii_whitespace() || matches!(n, b';' | b',' | b']' | b')')
                })
            {
                break;
            }
            self.bump();
        }
        let label = std::str::from_utf8(&self.src[start..self.pos]).map_err(|e| self.err(e))?;
        if label.is_empty() {
            return Err(self.err("empty blank node label"));
        }
        if let Some(existing) = self.blank_labels.get(label) {
            return Ok(existing.clone());
        }
        let node = self.graph.fresh_blank();
        self.blank_labels.insert(label.to_owned(), node.clone());
        Ok(node)
    }

    fn read_string_literal(&mut self) -> Result<Term, String> {
        let quote = self.bump().ok_or_else(|| self.err("expected quote"))?;
        let long = self.src.get(self.pos..self.pos + 2) == Some(&[quote, quote]);
        if long {
            self.pos += 2;
        }
        let mut value = String::new();
        loop {
            let Some(b) = self.bump() else {
                return Err(self.err("unterminated string literal"));
            };
            if b == quote {
                if !long {
                    break;
                }
                if self.src.get(self.pos..self.pos + 2) == Some(&[quote, quote]) {
                    self.pos += 2;
                    break;
                }
                value.push(quote as char);
            } else if b == b'\\' {
                value.push(self.read_string_escape()?);
            } else if !long && matches!(b, b'\n' | b'\r') {
                return Err(self.err("newline in single-line string literal"));
            } else {
                value.push(self.read_utf8_char(b)?);
            }
        }
        let mut lang = None;
        let mut datatype = None;
        if self.peek() == Some(b'@') {
            self.bump();
            let start = self.pos;
            while let Some(b) = self.peek() {
                if b.is_ascii_alphanumeric() || b == b'-' {
                    self.bump();
                } else {
                    break;
                }
            }
            lang = Some(
                std::str::from_utf8(&self.src[start..self.pos])
                    .map_err(|e| self.err(e))?
                    .to_owned(),
            );
        } else if self.src.get(self.pos..self.pos + 2) == Some(b"^^") {
            self.pos += 2;
            datatype = Some(if self.peek() == Some(b'<') {
                self.read_iri_ref()?
            } else {
                self.read_prefixed_name()?
            });
        }
        Ok(Term::Literal {
            value,
            datatype,
            lang,
        })
    }

    fn read_numeric_literal(&mut self) -> Result<Term, String> {
        let start = self.pos;
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.bump();
        }
        let mut has_dot = false;
        let mut has_exp = false;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.bump();
            } else if b == b'.' && !has_dot && !has_exp {
                // Only consume '.' if followed by a digit or exponent (otherwise it's statement terminator)
                if self
                    .src
                    .get(self.pos + 1)
                    .is_some_and(|n| n.is_ascii_digit() || matches!(n, b'e' | b'E'))
                {
                    has_dot = true;
                    self.bump();
                } else {
                    break;
                }
            } else if matches!(b, b'e' | b'E') && !has_exp {
                has_exp = true;
                self.bump();
                if matches!(self.peek(), Some(b'+' | b'-')) {
                    self.bump();
                }
            } else {
                break;
            }
        }
        let raw = std::str::from_utf8(&self.src[start..self.pos]).map_err(|e| self.err(e))?;
        if raw.is_empty() || matches!(raw, "+" | "-" | ".") {
            return Err(self.err(format!("invalid numeric literal '{raw}'")));
        }
        let datatype = if has_exp {
            XSD_DOUBLE
        } else if has_dot {
            XSD_DECIMAL
        } else {
            XSD_INTEGER
        };
        Ok(Term::Literal {
            value: raw.to_owned(),
            datatype: Some(datatype.into()),
            lang: None,
        })
    }

    fn read_string_escape(&mut self) -> Result<char, String> {
        match self.bump() {
            Some(b't') => Ok('\t'),
            Some(b'b') => Ok('\u{0008}'),
            Some(b'n') => Ok('\n'),
            Some(b'r') => Ok('\r'),
            Some(b'f') => Ok('\u{000C}'),
            Some(b'"') => Ok('"'),
            Some(b'\'') => Ok('\''),
            Some(b'\\') => Ok('\\'),
            Some(b'u') => self.read_hex_char(4),
            Some(b'U') => self.read_hex_char(8),
            Some(other) => Err(self.err(format!("unknown escape '\\{}'", other as char))),
            None => Err(self.err("unterminated escape sequence")),
        }
    }

    fn read_unicode_escape(&mut self) -> Result<char, String> {
        match self.bump() {
            Some(b'u') => self.read_hex_char(4),
            Some(b'U') => self.read_hex_char(8),
            Some(other) => Err(self.err(format!("unknown IRI escape '\\{}'", other as char))),
            None => Err(self.err("unterminated IRI escape")),
        }
    }

    fn read_hex_char(&mut self, digits: usize) -> Result<char, String> {
        let start = self.pos;
        for _ in 0..digits {
            self.bump()
                .ok_or_else(|| self.err("truncated unicode escape"))?;
        }
        let hex = std::str::from_utf8(&self.src[start..self.pos]).map_err(|e| self.err(e))?;
        let code = u32::from_str_radix(hex, 16)
            .map_err(|_| self.err(format!("invalid unicode escape '{hex}'")))?;
        char::from_u32(code).ok_or_else(|| self.err(format!("invalid unicode scalar U+{code:X}")))
    }

    fn read_utf8_char(&mut self, first: u8) -> Result<char, String> {
        if first < 0x80 {
            return Ok(first as char);
        }
        let width = if first & 0xE0 == 0xC0 {
            2
        } else if first & 0xF0 == 0xE0 {
            3
        } else if first & 0xF8 == 0xF0 {
            4
        } else {
            return Err(self.err("invalid UTF-8 lead byte"));
        };
        let start = self.pos - 1;
        for _ in 1..width {
            self.bump()
                .ok_or_else(|| self.err("truncated UTF-8 sequence"))?;
        }
        let s = std::str::from_utf8(&self.src[start..self.pos]).map_err(|e| self.err(e))?;
        s.chars()
            .next()
            .ok_or_else(|| self.err("empty UTF-8 character"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_properties_preserve_order_across_documents() {
        let mut graph = Graph::default();
        for value in ["first", "second"] {
            graph
                .parse_str(
                    &format!(
                        r#"<urn:fx> <urn:key> "{value}" .
                <urn:other> <urn:key> "unrelated" ."#
                    ),
                    "file:///test.ttl",
                )
                .unwrap();
        }
        let subject = Term::Iri("urn:fx".into());
        let values = graph.objects(&subject, "urn:key");
        assert_eq!(
            values
                .iter()
                .map(|t| t.as_str().unwrap())
                .collect::<Vec<_>>(),
            ["first", "second"]
        );
        assert_eq!(graph.object(&subject, "urn:key"), Some(values[0]));
        assert!(graph.has_triple(&subject, "urn:key", values[1]));
    }

    #[test]
    fn parses_lv2_manifest_and_ports_with_collections_and_blank_nodes() {
        let ttl = r#"
@prefix lv2:  <http://lv2plug.in/ns/lv2core#> .
@prefix doap: <http://usefulinc.com/ns/doap#> .
@prefix foaf: <http://xmlns.com/foaf/0.1/> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix rdf:  <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .

<http://example.org/gain>
    a lv2:Plugin , lv2:AmplifierPlugin ;
    lv2:binary <gain.so> ;
    doap:name "Test Gain" ;
    doap:maintainer [
        foaf:name "Otozane" ;
    ] ;
    lv2:port [
        a lv2:AudioPort , lv2:InputPort ;
        lv2:index 0 ;
        lv2:symbol "in" ;
        lv2:name "Input" ;
    ] , [
        a lv2:ControlPort , lv2:InputPort ;
        lv2:index 1 ;
        lv2:symbol "mode" ;
        lv2:name "Mode" ;
        lv2:default 0 ;
        lv2:minimum 0 ;
        lv2:maximum 1 ;
        lv2:portProperty lv2:enumeration , lv2:integer ;
        lv2:scalePoint [
            rdfs:label "Off" ;
            rdf:value 0 ;
        ] , [
            rdfs:label "On" ;
            rdf:value 1 ;
        ] ;
    ] .
"#;
        let mut graph = Graph::default();
        graph
            .parse_str(ttl, "file:///tmp/gain.lv2/manifest.ttl")
            .unwrap();
        let subj = Term::Iri("http://example.org/gain".into());
        assert_eq!(
            graph
                .object(&subj, "http://usefulinc.com/ns/doap#name")
                .and_then(Term::as_str),
            Some("Test Gain")
        );
        assert_eq!(
            graph
                .object(&subj, "http://lv2plug.in/ns/lv2core#binary")
                .and_then(Term::as_iri),
            Some("file:///tmp/gain.lv2/gain.so")
        );
        let ports = graph.objects(&subj, "http://lv2plug.in/ns/lv2core#port");
        assert_eq!(ports.len(), 2);
    }

    #[test]
    fn resolves_file_uri_with_spaces() {
        let path = Path::new("/tmp/my plugins/test.lv2/manifest.ttl");
        let uri = path_to_file_uri(path);
        let resolved = resolve_iri(&uri, "gain.dylib");
        assert_eq!(
            file_uri_to_path(&resolved).as_deref(),
            Some(Path::new("/tmp/my plugins/test.lv2/gain.dylib"))
        );
    }

    #[test]
    fn preserves_trailing_slash_on_resolved_iris() {
        assert_eq!(
            resolve_iri("https://example.org/effects/", "."),
            "https://example.org/effects/"
        );
        assert_eq!(
            resolve_iri("https://example.org/effects/", "sub/"),
            "https://example.org/effects/sub/"
        );
        assert_eq!(
            resolve_iri("https://example.org/effects/", "gain"),
            "https://example.org/effects/gain"
        );
    }

    #[test]
    fn allows_prefix_and_base_as_prefix_names() {
        let ttl = r#"
@prefix base: <http://example.org/base/> .
@prefix prefix: <http://example.org/prefix/> .

base:gain prefix:name "ok" .
"#;
        let mut graph = Graph::default();
        graph.parse_str(ttl, "file:///tmp/test.ttl").unwrap();
        let subj = Term::Iri("http://example.org/base/gain".into());
        assert_eq!(
            graph
                .object(&subj, "http://example.org/prefix/name")
                .and_then(Term::as_str),
            Some("ok")
        );
    }

    #[test]
    fn rejects_adjacent_predicate_object_pairs_without_semicolon() {
        let ttl = r#"
@prefix ex: <http://example.org/> .
ex:a ex:p1 "v1" ex:p2 "v2" .
"#;
        let mut graph = Graph::default();
        assert!(graph.parse_str(ttl, "file:///tmp/test.ttl").is_err());
    }

    #[test]
    fn scopes_blank_node_labels_per_document_without_aliasing_anonymous_nodes() {
        let mut graph = Graph::default();
        let doc1 = r#"
@prefix ex: <http://example.org/> .
ex:a ex:port _:out ; ex:other [ ex:v 1 ] .
_:out ex:v 2 .
"#;
        let doc2 = r#"
@prefix ex: <http://example.org/> .
ex:b ex:port _:out .
"#;
        graph.parse_str(doc1, "file:///tmp/doc1.ttl").unwrap();
        graph.parse_str(doc2, "file:///tmp/doc2.ttl").unwrap();

        let a_port = graph
            .object(
                &Term::Iri("http://example.org/a".into()),
                "http://example.org/port",
            )
            .unwrap()
            .clone();
        let a_other = graph
            .object(
                &Term::Iri("http://example.org/a".into()),
                "http://example.org/other",
            )
            .unwrap()
            .clone();
        let b_port = graph
            .object(
                &Term::Iri("http://example.org/b".into()),
                "http://example.org/port",
            )
            .unwrap()
            .clone();

        assert_ne!(a_port, a_other);
        assert_ne!(a_port, b_port);
        assert_eq!(
            graph
                .object(&a_port, "http://example.org/v")
                .and_then(Term::as_i32),
            Some(2)
        );
    }

    #[test]
    fn parses_double_with_exponent_immediately_after_decimal_point() {
        let ttl = r#"
@prefix ex: <http://example.org/> .
ex:a ex:d1 1.e2 ; ex:d2 1.E-2 ; ex:i 1. .
"#;
        let mut graph = Graph::default();
        assert!(graph.parse_str(ttl, "file:///tmp/test.ttl").is_err());

        let valid = r#"
@prefix ex: <http://example.org/> .
ex:a ex:d1 1.e2 ; ex:d2 1.E-2 ; ex:i 1 .
"#;
        let mut graph = Graph::default();
        graph.parse_str(valid, "file:///tmp/test.ttl").unwrap();
        let subj = Term::Iri("http://example.org/a".into());
        assert_eq!(
            graph
                .object(&subj, "http://example.org/d1")
                .and_then(Term::as_f32),
            Some(100.0)
        );
        assert_eq!(
            graph
                .object(&subj, "http://example.org/d2")
                .and_then(Term::as_f32),
            Some(0.01)
        );
        assert_eq!(
            graph
                .object(&subj, "http://example.org/i")
                .and_then(Term::as_i32),
            Some(1)
        );
    }
}
