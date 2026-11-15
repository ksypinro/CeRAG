//! Documentation structure and blob-level annotations (BP-17).
//!
//! - Markdown headings become [`Section`]s: each spans its heading line to the next heading of the same
//!   or a higher level, nested under the heading above it (ING-033).
//! - Markdown links (`[text](target)`, `<path>`, reference definitions) and inline code spans become
//!   [`DocLink`]s; the link step resolves them to `DOCUMENTS` edges.
//! - Every blob gets its `SPDX-License-Identifier` (CON-040) and the string literals that name
//!   configuration keys (ING-032).

use cerag_facts::{DocLink, FactSegment, KeyRef, Range, Section, key_like, spdx_header};

/// Most links and code spans kept per file.
const MAX_LINKS: usize = 5_000;
/// Most key-like string literals kept per file.
const MAX_KEYS: usize = 2_000;

/// Sets the licence, the configuration-key references and the near-duplicate fingerprints of a segment
/// from its blob.
pub(crate) fn annotate(seg: &mut FactSegment, bytes: &[u8]) {
    seg.licence = spdx_header(bytes);
    seg.fingerprints = cerag_facts::similarity::fingerprints(seg, bytes);
    seg.keys.clear();
    for r in &seg.strings {
        if seg.keys.len() >= MAX_KEYS {
            break;
        }
        let (s, e) = (r.start as usize, (r.end as usize).min(bytes.len()));
        if s >= e || e - s > 200 {
            continue;
        }
        let raw = String::from_utf8_lossy(&bytes[s..e]);
        let inner = raw
            .trim_start_matches(|c: char| c.is_ascii_alphabetic() || c == '@' || c == '$')
            .trim_matches(|c| matches!(c, '"' | '\'' | '`'));
        if let Some(name) = key_like(inner) {
            seg.keys.push(KeyRef { range: *r, name });
        }
    }
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let t = line.trim_start_matches(' ');
    if line.len() - t.len() > 3 {
        return None;
    }
    let level = t.chars().take_while(|&c| c == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &t[level..];
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    let text = rest.trim().trim_end_matches('#').trim_end();
    (!text.is_empty()).then_some((level, text))
}

/// Sections and links of a Markdown file: (sections, links). Fenced code is skipped.
pub(crate) fn markdown(src: &str) -> (Vec<Section>, Vec<DocLink>) {
    let mut lines: Vec<(usize, &str)> = Vec::new();
    let mut pos = 0;
    for l in src.split_inclusive('\n') {
        lines.push((pos, l.trim_end_matches(['\n', '\r'])));
        pos += l.len();
    }
    // Fenced lines.
    let mut fenced = vec![false; lines.len()];
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].1.trim_start_matches(' ');
        let c = t.chars().next();
        if lines[i].1.len() - t.len() <= 3 && matches!(c, Some('`') | Some('~')) {
            let ch = c.expect("checked");
            let n = t.chars().take_while(|&x| x == ch).count();
            if n >= 3 {
                let mut j = i + 1;
                while j < lines.len() {
                    let u = lines[j].1.trim_start_matches(' ');
                    if u.chars().take_while(|&x| x == ch).count() >= n
                        && u.trim_start_matches(ch).trim().is_empty()
                    {
                        break;
                    }
                    j += 1;
                }
                for f in fenced.iter_mut().take((j + 1).min(lines.len())).skip(i) {
                    *f = true;
                }
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    // Headings: ATX (`## x`) and setext (`x` over `===` or `---`).
    let mut heads: Vec<(usize, usize, usize, String)> = Vec::new(); // (line, level, name start, text)
    for (k, &(off, l)) in lines.iter().enumerate() {
        if fenced[k] {
            continue;
        }
        if let Some((level, text)) = heading(l) {
            let start = off + l.find(text).unwrap_or(0);
            heads.push((k, level, start, text.to_string()));
        } else if k + 1 < lines.len()
            && !fenced[k + 1]
            && !l.trim().is_empty()
            && !l.starts_with(['#', '>', '-', '*', '|'])
        {
            let u = lines[k + 1].1.trim();
            let level = if u.len() >= 2 && u.chars().all(|c| c == '=') {
                1
            } else if u.len() >= 2 && u.chars().all(|c| c == '-') && !heads.iter().any(|h| h.0 == k) {
                2
            } else {
                0
            };
            if level > 0 {
                let text = l.trim();
                heads.push((k, level, off + l.find(text).unwrap_or(0), text.to_string()));
            }
        }
    }
    let mut sections: Vec<Section> = Vec::new();
    let mut stack: Vec<(usize, u32)> = Vec::new(); // (level, index)
    for (idx, (line, level, name_start, text)) in heads.iter().enumerate() {
        let end = heads[idx + 1..]
            .iter()
            .find(|h| h.1 <= *level)
            .map(|h| lines[h.0].0)
            .unwrap_or(src.len());
        while stack.last().is_some_and(|(l, _)| *l >= *level) {
            stack.pop();
        }
        let id = sections.len() as u32;
        sections.push(Section {
            title: text.clone(),
            level: *level as u8,
            title_range: Range::new(*name_start, name_start + text.len()),
            range: Range::new(lines[*line].0, end),
            parent: stack.last().map(|(_, i)| *i),
        });
        stack.push((*level, id));
    }
    // Links and code spans, outside fences.
    let mut links = Vec::new();
    for (k, &(off, l)) in lines.iter().enumerate() {
        if fenced[k] || links.len() >= MAX_LINKS {
            continue;
        }
        let b = l.as_bytes();
        // Reference definitions: `[id]: target`.
        let t = l.trim_start();
        if t.starts_with('[')
            && let Some(close) = t.find("]:")
        {
            let target = t[close + 2..].split_whitespace().next().unwrap_or("");
            if !target.is_empty() {
                let s = off + (l.len() - t.len()) + close + 2;
                links.push(DocLink {
                    range: Range::new(s, s + t[close + 2..].len()),
                    target: target.trim_matches(['<', '>']).to_string(),
                    code: false,
                });
            }
            continue;
        }
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'`' => {
                    let n = b[i..].iter().take_while(|&&c| c == b'`').count();
                    let fence = &l[i..i + n];
                    if let Some(j) = l[i + n..].find(fence) {
                        let inner = l[i + n..i + n + j].trim();
                        if !inner.is_empty() && inner.len() <= 200 {
                            links.push(DocLink {
                                range: Range::new(off + i, off + i + n + j + n),
                                target: inner.to_string(),
                                code: true,
                            });
                        }
                        i += n + j + n;
                        continue;
                    }
                    i += n;
                }
                b']' if b.get(i + 1) == Some(&b'(') => {
                    if let Some(j) = l[i + 2..].find(')') {
                        let target = l[i + 2..i + 2 + j]
                            .split_whitespace()
                            .next()
                            .unwrap_or("")
                            .trim_matches(['<', '>']);
                        if !target.is_empty() {
                            links.push(DocLink {
                                range: Range::new(off + i + 2, off + i + 2 + j),
                                target: target.to_string(),
                                code: false,
                            });
                        }
                        i += j + 3;
                        continue;
                    }
                    i += 1;
                }
                b'<' => {
                    if let Some(j) = l[i + 1..].find('>') {
                        let target = &l[i + 1..i + 1 + j];
                        if !target.contains(' ')
                            && (target.contains('/') || target.contains("://"))
                            && !target.starts_with('/')
                            && !target.contains('=')
                        {
                            links.push(DocLink {
                                range: Range::new(off + i + 1, off + i + 1 + j),
                                target: target.to_string(),
                                code: false,
                            });
                        }
                    }
                    i += 1;
                }
                _ => i += 1,
            }
        }
    }
    (sections, links)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_nest_and_links_skip_fences() {
        let src = "# Guide\n\nSee [the store](src/store.py#L3) and `Store.save`.\n\n## Install\n\nRun it.\n\n```sh\n# not a heading\n`not code`\n```\n\nUsage\n-----\n\n[ref]: ../docs/api.md\n\n# Other\n";
        let (s, l) = markdown(src);
        let names: Vec<(&str, u8, Option<u32>)> =
            s.iter().map(|x| (x.title.as_str(), x.level, x.parent)).collect();
        assert_eq!(
            names,
            [
                ("Guide", 1, None),
                ("Install", 2, Some(0)),
                ("Usage", 2, Some(0)),
                ("Other", 1, None)
            ]
        );
        assert_eq!(
            &src[s[1].range.start as usize..s[1].range.end as usize]
                .lines()
                .next(),
            &Some("## Install")
        );
        assert!(src[s[0].range.start as usize..s[0].range.end as usize].contains("Usage"));
        let t: Vec<(&str, bool)> = l.iter().map(|x| (x.target.as_str(), x.code)).collect();
        assert_eq!(
            t,
            [
                ("src/store.py#L3", false),
                ("Store.save", true),
                ("../docs/api.md", false)
            ]
        );
        assert_eq!(
            &src[s[0].title_range.start as usize..s[0].title_range.end as usize],
            "Guide"
        );
    }
}
