//! A reader for SCIP indexes (BP-21, GRA-080): the ground truth that graph accuracy is measured
//! against.
//!
//! SCIP (Sourcegraph's code intelligence protocol) is a protobuf format written by compiler-grade
//! indexers such as `rust-analyzer scip`, `scip-python` and `scip-typescript`. The small
//! protobuf reader decodes what graph ingestion and accuracy measurement need.

use serde::{Deserialize, Serialize};

/// An occurrence's role bits (`SymbolRole`).
pub mod role {
    /// The occurrence defines the symbol.
    pub const DEFINITION: i32 = 0x1;
    /// The occurrence imports the symbol.
    pub const IMPORT: i32 = 0x2;
}

/// How character offsets in a document count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Encoding {
    /// Not stated: UTF-16 code units, as the protocol's default.
    #[default]
    Unspecified,
    /// UTF-8 bytes from the line start.
    Utf8,
    /// UTF-16 code units from the line start.
    Utf16,
    /// Unicode scalar values from the line start.
    Utf32,
}

/// One occurrence of a symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Occurrence {
    /// 0-based line.
    pub line: u32,
    /// Start column, in the document's encoding.
    pub start: u32,
    /// End line.
    pub end_line: u32,
    /// End column.
    pub end: u32,
    /// The symbol.
    pub symbol: String,
    /// Role bits.
    pub roles: i32,
}

/// An implementation relationship declared by the indexer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Implementation {
    /// The implementing symbol.
    pub symbol: String,
    /// The symbol it implements.
    pub target: String,
}

impl Occurrence {
    /// Whether the occurrence defines its symbol.
    pub fn is_definition(&self) -> bool {
        self.roles & role::DEFINITION != 0
    }
}

/// One document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Document {
    /// Path relative to the project root.
    pub path: String,
    /// Language as the indexer names it.
    pub language: String,
    /// Position encoding.
    pub encoding: Encoding,
    /// Occurrences.
    pub occurrences: Vec<Occurrence>,
    /// Embedded source, when supplied by the indexer.
    pub text: Option<String>,
    /// Implementation relationships for symbols defined here.
    pub implementations: Vec<Implementation>,
}

/// A decoded index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Index {
    /// The indexer's name and version.
    pub tool: String,
    /// The project root URI.
    pub project_root: String,
    /// Documents.
    pub documents: Vec<Document>,
}

/// A decoding error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScipError(pub String);

impl std::fmt::Display for ScipError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SCIP: {}", self.0)
    }
}

impl std::error::Error for ScipError {}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

enum Value<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed,
}

impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Reader { b, i: 0 }
    }

    fn done(&self) -> bool {
        self.i >= self.b.len()
    }

    fn varint(&mut self) -> Result<u64, ScipError> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = *self
                .b
                .get(self.i)
                .ok_or_else(|| ScipError("truncated varint".into()))?;
            self.i += 1;
            if shift == 63 && byte > 1 {
                return Err(ScipError("varint exceeds 64 bits".into()));
            }
            v |= ((byte & 0x7f) as u64) << shift;
            if byte & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(ScipError("varint too long".into()))
    }

    /// The next field: (number, value).
    fn field(&mut self) -> Result<(u32, Value<'a>), ScipError> {
        let key = self.varint()?;
        let (num, wire) = ((key >> 3) as u32, key & 7);
        let v = match wire {
            0 => Value::Varint(self.varint()?),
            1 => {
                self.skip(8)?;
                Value::Fixed
            }
            2 => {
                let n = self.varint()? as usize;
                let end = self
                    .i
                    .checked_add(n)
                    .filter(|&e| e <= self.b.len())
                    .ok_or_else(|| ScipError("truncated field".into()))?;
                let s = &self.b[self.i..end];
                self.i = end;
                Value::Bytes(s)
            }
            5 => {
                self.skip(4)?;
                Value::Fixed
            }
            w => return Err(ScipError(format!("unsupported wire type {w}"))),
        };
        Ok((num, v))
    }

    fn skip(&mut self, n: usize) -> Result<(), ScipError> {
        if self.i + n > self.b.len() {
            return Err(ScipError("truncated fixed field".into()));
        }
        self.i += n;
        Ok(())
    }
}

fn string(b: &[u8]) -> Result<String, ScipError> {
    String::from_utf8(b.to_vec()).map_err(|_| ScipError("invalid UTF-8 string".into()))
}

fn range_value(range: &mut Vec<u32>, value: u64) -> Result<(), ScipError> {
    if range.len() >= 4 || value > i32::MAX as u64 {
        return Err(ScipError("invalid occurrence range".into()));
    }
    range.push(value as u32);
    Ok(())
}

fn occurrence(b: &[u8]) -> Result<Occurrence, ScipError> {
    let mut r = Reader::new(b);
    let mut range: Vec<u32> = Vec::new();
    let mut symbol = String::new();
    let mut roles = 0i32;
    while !r.done() {
        match r.field()? {
            (1, Value::Bytes(packed)) => {
                let mut p = Reader::new(packed);
                while !p.done() {
                    range_value(&mut range, p.varint()?)?;
                }
            }
            (1, Value::Varint(v)) => range_value(&mut range, v)?,
            (2, Value::Bytes(s)) => symbol = string(s)?,
            (3, Value::Varint(v)) => roles = v as i32,
            _ => {}
        }
    }
    let (line, start, end_line, end) = match range.as_slice() {
        [l, s, e] => (*l, *s, *l, *e),
        [l, s, el, e] => (*l, *s, *el, *e),
        _ => {
            return Err(ScipError(format!(
                "occurrence range has {} elements",
                range.len()
            )));
        }
    };
    Ok(Occurrence {
        line,
        start,
        end_line,
        end,
        symbol,
        roles,
    })
}

fn implementations(b: &[u8], out: &mut Vec<Implementation>) -> Result<(), ScipError> {
    let mut r = Reader::new(b);
    let mut symbol = String::new();
    let mut targets = Vec::new();
    while !r.done() {
        match r.field()? {
            (1, Value::Bytes(s)) => symbol = string(s)?,
            (4, Value::Bytes(rel)) => {
                let mut rel = Reader::new(rel);
                let mut target = String::new();
                let mut implements = false;
                while !rel.done() {
                    match rel.field()? {
                        (1, Value::Bytes(s)) => target = string(s)?,
                        (3, Value::Varint(v)) => implements = v != 0,
                        _ => {}
                    }
                }
                if implements && !target.is_empty() {
                    targets.push(target);
                }
            }
            _ => {}
        }
    }
    if !symbol.is_empty() {
        out.extend(targets.into_iter().map(|target| Implementation {
            symbol: symbol.clone(),
            target,
        }));
    }
    Ok(())
}

fn document(b: &[u8]) -> Result<Document, ScipError> {
    let mut r = Reader::new(b);
    let mut d = Document::default();
    while !r.done() {
        match r.field()? {
            (1, Value::Bytes(s)) => d.path = string(s)?,
            (2, Value::Bytes(s)) => d.occurrences.push(occurrence(s)?),
            (3, Value::Bytes(s)) => implementations(s, &mut d.implementations)?,
            (4, Value::Bytes(s)) => d.language = string(s)?,
            (5, Value::Bytes(s)) => d.text = Some(string(s)?),
            (6, Value::Varint(v)) => {
                d.encoding = match v {
                    1 => Encoding::Utf8,
                    2 => Encoding::Utf16,
                    3 => Encoding::Utf32,
                    _ => Encoding::Unspecified,
                }
            }
            _ => {}
        }
    }
    Ok(d)
}

/// Decodes an index.
pub fn decode(bytes: &[u8]) -> Result<Index, ScipError> {
    let mut r = Reader::new(bytes);
    let mut idx = Index::default();
    while !r.done() {
        match r.field()? {
            (1, Value::Bytes(meta)) => {
                let mut m = Reader::new(meta);
                while !m.done() {
                    match m.field()? {
                        (2, Value::Bytes(tool)) => {
                            let mut t = Reader::new(tool);
                            let (mut name, mut version) = (String::new(), String::new());
                            while !t.done() {
                                match t.field()? {
                                    (1, Value::Bytes(s)) => name = string(s)?,
                                    (2, Value::Bytes(s)) => version = string(s)?,
                                    _ => {}
                                }
                            }
                            idx.tool = format!("{name} {version}").trim().to_string();
                        }
                        (3, Value::Bytes(s)) => idx.project_root = string(s)?,
                        _ => {}
                    }
                }
            }
            (2, Value::Bytes(doc)) => idx.documents.push(document(doc)?),
            _ => {}
        }
    }
    Ok(idx)
}

/// Decodes an absolute, local file URI such as the ones carried in SCIP and LSP messages.
pub fn file_uri_path(uri: &str) -> Option<std::path::PathBuf> {
    let path = uri.strip_prefix("file://").filter(|p| p.starts_with('/'))?;
    let mut decoded = Vec::new();
    let mut bytes = path.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hex = |b| char::from(b).to_digit(16);
            let hi = bytes.next().and_then(hex)?;
            let lo = bytes.next().and_then(hex)?;
            decoded.push((hi * 16 + lo) as u8);
        } else {
            decoded.push(b);
        }
    }
    let path = String::from_utf8(decoded).ok()?;
    (!path.chars().any(char::is_control)).then(|| path.into())
}

/// Whether an index names the exact (canonical) project directory it was run in.
pub fn root_matches(uri: &str, project: &std::path::Path) -> bool {
    file_uri_path(uri).as_deref() == Some(project)
}

/// The UTF-8 byte offset of column `col` (in `enc`) in `line`.
pub fn byte_column(line: &str, col: u32, enc: Encoding) -> usize {
    match enc {
        Encoding::Utf8 => (col as usize).min(line.len()),
        Encoding::Utf16 | Encoding::Unspecified => {
            let mut units = 0u32;
            for (i, ch) in line.char_indices() {
                if units >= col {
                    return i;
                }
                units += ch.len_utf16() as u32;
            }
            line.len()
        }
        Encoding::Utf32 => line
            .char_indices()
            .nth(col as usize)
            .map_or(line.len(), |(i, _)| i),
    }
}

/// Local symbols (`local 12`) name variables inside one document.
pub fn is_local(symbol: &str) -> bool {
    symbol.starts_with("local ")
}

/// The kind of a symbol, from the suffix of its last descriptor: `type` (`#`), `method` (`().`),
/// `term` (`.`: fields, constants, functions in some indexers), `namespace` (`/`), `macro` (`!`),
/// `parameter` (`(x)`), `type_parameter` (`[T]`), or `other`.
pub fn kind(symbol: &str) -> &'static str {
    let s = symbol.trim_end();
    if s.ends_with("().") {
        "method"
    } else if s.ends_with('#') {
        "type"
    } else if s.ends_with('/') {
        "namespace"
    } else if s.ends_with('!') {
        "macro"
    } else if s.ends_with(')') {
        "parameter"
    } else if s.ends_with(']') {
        "type_parameter"
    } else if s.ends_with('.') {
        "term"
    } else {
        "other"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                break;
            }
            out.push(b | 0x80);
        }
    }

    fn field(num: u32, wire: u8, payload: &[u8], out: &mut Vec<u8>) {
        varint(((num as u64) << 3) | wire as u64, out);
        if wire == 2 {
            varint(payload.len() as u64, out);
        }
        out.extend_from_slice(payload);
    }

    #[test]
    fn a_hand_built_index_decodes() {
        let mut occ = Vec::new();
        let mut range = Vec::new();
        for v in [3u64, 4, 9] {
            varint(v, &mut range);
        }
        field(1, 2, &range, &mut occ);
        field(2, 2, b"rust-analyzer cargo a 1.0 b/c().", &mut occ);
        let mut roles = Vec::new();
        varint(1, &mut roles);
        field(3, 0, &roles, &mut occ);
        let mut doc = Vec::new();
        field(1, 2, b"src/lib.rs", &mut doc);
        field(2, 2, &occ, &mut doc);
        field(4, 2, b"rust", &mut doc);
        let mut enc = Vec::new();
        varint(1, &mut enc);
        field(6, 0, &enc, &mut doc);
        let mut tool = Vec::new();
        field(1, 2, b"rust-analyzer", &mut tool);
        field(2, 2, b"1.99", &mut tool);
        let mut meta = Vec::new();
        field(2, 2, &tool, &mut meta);
        field(3, 2, b"file:///r", &mut meta);
        let mut index = Vec::new();
        field(1, 2, &meta, &mut index);
        field(2, 2, &doc, &mut index);
        let i = decode(&index).unwrap();
        assert_eq!(i.tool, "rust-analyzer 1.99");
        assert_eq!(i.documents.len(), 1);
        let d = &i.documents[0];
        assert_eq!(
            (d.path.as_str(), d.language.as_str(), d.encoding),
            ("src/lib.rs", "rust", Encoding::Utf8)
        );
        let o = &d.occurrences[0];
        assert_eq!((o.line, o.start, o.end_line, o.end), (3, 4, 3, 9));
        assert!(o.is_definition());
        assert_eq!(kind(&o.symbol), "method");
        assert!(
            decode(&index[..index.len() - 3]).is_err(),
            "truncated input is an error"
        );
    }

    #[test]
    fn columns_convert_between_encodings() {
        let line = "a é 𝄞 b";
        assert_eq!(byte_column(line, 4, Encoding::Utf8), 4);
        // 'b' is at UTF-16 unit 7 ('𝄞' is two units) and scalar 6.
        assert_eq!(&line[byte_column(line, 7, Encoding::Utf16)..], "b");
        assert_eq!(&line[byte_column(line, 6, Encoding::Utf32)..], "b");
        assert_eq!(kind("scip-python python p 1 m/C#"), "type");
        assert_eq!(kind("x m/f()."), "method");
        assert_eq!(kind("x m/X."), "term");
        assert!(is_local("local 3"));
    }
}
