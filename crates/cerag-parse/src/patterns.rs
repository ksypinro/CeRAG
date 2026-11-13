//! Line-pattern extraction for languages without a grammar (ING-024).
//!
//! Each line is matched against the language's patterns; the first match makes a symbol. Nesting comes
//! from indentation, and a symbol's body runs until the next line indented no deeper. Results are
//! labelled [`Precision::Pattern`]: definitions and imports only, no occurrences or scopes.

use crate::extract::empty_segment;
use crate::registry::Language;
use cerag_facts::{Binding, FactSegment, Import, Precision, Range, Symbol, SymbolKind};
use regex::Regex;
use std::sync::OnceLock;

struct CompiledPatterns {
    defs: Vec<(SymbolKind, Regex)>,
    imports: Vec<Regex>,
}

fn compiled(lang: &Language) -> Result<&'static CompiledPatterns, String> {
    static CACHE: OnceLock<Vec<OnceLock<Result<CompiledPatterns, String>>>> = OnceLock::new();
    let reg = crate::Registry::builtin();
    let cache = CACHE.get_or_init(|| reg.languages().iter().map(|_| OnceLock::new()).collect());
    let i = reg
        .languages()
        .iter()
        .position(|l| l.name == lang.name)
        .ok_or("unknown language")?;
    cache[i]
        .get_or_init(|| {
            let l = &reg.languages()[i];
            let mut defs = Vec::new();
            for p in &l.patterns {
                let kind = SymbolKind::parse(&p.kind)
                    .ok_or_else(|| format!("{}: unknown kind `{}`", l.name, p.kind))?;
                let re = Regex::new(&format!("(?m){}", p.regex)).map_err(|e| format!("{}: {e}", l.name))?;
                if re.capture_names().all(|n| n != Some("name")) {
                    return Err(format!("{}: pattern without a `name` group", l.name));
                }
                defs.push((kind, re));
            }
            let mut imports = Vec::new();
            for p in &l.import_patterns {
                let re = Regex::new(&format!("(?m){p}")).map_err(|e| format!("{}: {e}", l.name))?;
                if re.capture_names().all(|n| n != Some("source")) {
                    return Err(format!("{}: import pattern without a `source` group", l.name));
                }
                imports.push(re);
            }
            Ok(CompiledPatterns { defs, imports })
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Validates a pattern language's regexes.
pub(crate) fn validate(lang: &Language) -> Result<(), String> {
    compiled(lang).map(|_| ())
}

fn indent(line: &str) -> usize {
    line.chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

/// Extracts definitions and imports from `src` (the blob from byte `base`).
pub(crate) fn extract_patterns(
    lang: &Language,
    full: &[u8],
    base: usize,
    src: &str,
) -> Result<FactSegment, String> {
    let c = compiled(lang)?;
    let mut seg = empty_segment(&lang.name, lang.tier, &lang.extractor, Precision::Pattern, full);
    // (line start, line end, indent) for every line.
    let mut lines = Vec::new();
    let mut pos = 0;
    for l in src.split_inclusive('\n') {
        lines.push((pos, pos + l.len(), indent(l), l.trim().is_empty()));
        pos += l.len();
    }
    let mut found: Vec<(usize, usize, SymbolKind, Range, String)> = Vec::new(); // line idx, indent, kind, name range, name
    for (li, &(s, e, ind, blank)) in lines.iter().enumerate() {
        if blank {
            continue;
        }
        let line = &src[s..e];
        for (kind, re) in &c.defs {
            if let Some(cap) = re.captures(line) {
                let m = cap.name("name").expect("validated");
                let (name, r) = if m.as_str().is_empty() {
                    (
                        kind.name().to_string(),
                        Range::new(base + s + ind.min(line.len()), base + s + ind.min(line.len())),
                    )
                } else {
                    (
                        m.as_str().to_string(),
                        Range::new(base + s + m.start(), base + s + m.end()),
                    )
                };
                found.push((li, ind, *kind, r, name));
                break;
            }
        }
    }
    let mut stack: Vec<usize> = Vec::new();
    for (i, (li, ind, kind, name_range, name)) in found.iter().enumerate() {
        while let Some(&top) = stack.last() {
            if found[top].1 < *ind {
                break;
            }
            stack.pop();
        }
        // The body ends before the next non-blank line indented no deeper.
        let end_line = lines
            .iter()
            .enumerate()
            .skip(li + 1)
            .find(|(_, l)| !l.3 && l.2 <= *ind)
            .map(|(j, _)| j);
        let body_end = end_line.map(|j| lines[j].0).unwrap_or(src.len());
        let body_start = lines[*li].0;
        let parent = stack.last().copied();
        let qualified = match parent {
            Some(p) => format!("{}{}{}", seg.outline[p].qualified_name, lang.separator, name),
            None => name.clone(),
        };
        let sig_line = &src[lines[*li].0..lines[*li].1];
        seg.outline.push(Symbol {
            id: i as u32,
            kind: *kind,
            name: name.clone(),
            qualified_name: qualified,
            signature: sig_line
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .trim_end_matches(['{', ' '])
                .chars()
                .take(240)
                .collect(),
            visibility: None,
            doc: None,
            name_range: *name_range,
            body_range: Range::new(base + body_start, base + body_end),
            parent: parent.map(|p| p as u32),
            region: None,
        });
        stack.push(i);
    }
    for s in &seg.outline {
        if s.parent.is_none() {
            seg.scopes[0].bindings.push(Binding {
                name: s.name.clone(),
                name_range: s.name_range,
                symbol: Some(s.id),
            });
        }
    }
    for re in &c.imports {
        for cap in re.captures_iter(src) {
            let whole = cap.get(0).expect("match");
            let source = cap.name("source").expect("validated");
            seg.imports.push(Import {
                range: Range::new(base + whole.start(), base + whole.end()),
                kind: "pattern".into(),
                specifier: source.as_str().trim().to_string(),
                names: Vec::new(),
                alias: None,
                wildcard: source.as_str().contains('*'),
                reexport: false,
            });
        }
    }
    seg.imports.sort_by_key(|i| i.range);
    Ok(seg)
}
