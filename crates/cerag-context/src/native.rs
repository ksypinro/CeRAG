//! Native citation formats (CTX-078, BP-56): a pack emitted as a provider's own citable content, so a
//! client can render and check citations without parsing text.
//!
//! **Anthropic search results.** Each pack item becomes a `search_result` content block:
//!
//! ```json
//! {"type": "search_result", "source": "src/a.rs:10-41@1a2b3c4", "title": "src/a.rs · parse",
//!  "content": [{"type": "text", "text": "…lines 10 to 17…"}, {"type": "text", "text": "…"}],
//!  "citations": {"enabled": true}}
//! ```
//!
//! `source` is the item's CeRAG citation, which `open` accepts verbatim. Items shown in full are cut
//! into text blocks of [`BLOCK_LINES`] lines, so the `search_result_location` citations a model
//! returns (`search_result_index`, `start_block_index`, `end_block_index`, `cited_text`) map back to
//! exact lines through [`resolve`]. Elided, signature and name items are one block: a citation of one
//! maps to the item's whole span. Text blocks never carry `citations` themselves (a `user` turn may not,
//! from API version 2026-10-21), and are never empty: an item listed by name only gets a line naming it.
//!
//! Providers without a native mechanism for client-supplied content keep the text formats.

use crate::Level;
use crate::pack::PackItem;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Lines per text block of an item shown in full.
pub const BLOCK_LINES: u32 = 8;

/// Where each block of each result came from: per result, the item's citation parts and each block's
/// first and last line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Map {
    /// One entry per `search_result`, in order.
    pub results: Vec<ResultMap>,
}

/// One result's origin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultMap {
    /// The item's own citation, for items without a line span (whole files, notes).
    pub source: String,
    /// Path.
    pub path: String,
    /// Commit label of the item's citation.
    pub commit: String,
    /// Lines of each block, first and last.
    pub blocks: Vec<(u32, u32)>,
    /// Each block's text, for checking `cited_text`.
    #[serde(skip)]
    pub texts: Vec<String>,
}

fn commit_of(citation: &str) -> String {
    citation
        .rsplit_once('@')
        .map(|(_, c)| c.to_string())
        .unwrap_or_default()
}

/// A pack's items as Anthropic `search_result` blocks, and the map that resolves citations of them.
pub fn anthropic(items: &[PackItem]) -> (Vec<Value>, Map) {
    let mut blocks = Vec::new();
    let mut map = Map { results: Vec::new() };
    for it in items {
        let mut spans: Vec<(u32, u32)> = Vec::new();
        let mut texts: Vec<String> = Vec::new();
        let lines: Vec<&str> = it.text.lines().collect();
        // A whole file shown in full has no span (`path@c`) and starts at line 1.
        let whole_file = it.start_line == 0 && it.kind == "file";
        let start = if whole_file { 1 } else { it.start_line };
        let exact = it.level == Level::Full
            && it.elided.is_empty()
            && !lines.is_empty()
            && (whole_file || (start > 0 && lines.len() as u32 == it.end_line.saturating_sub(start) + 1));
        if exact {
            for (i, chunk) in lines.chunks(BLOCK_LINES as usize).enumerate() {
                let first = start + i as u32 * BLOCK_LINES;
                spans.push((first, first + chunk.len() as u32 - 1));
                texts.push(chunk.join("\n"));
            }
        } else {
            spans.push((it.start_line, it.end_line));
            // The API refuses empty text blocks; an item listed by name only says what it is.
            texts.push(if it.text.trim().is_empty() {
                format!(
                    "{} {} (listed by name; open {} for its text)",
                    it.kind, it.name, it.citation
                )
            } else {
                it.text.clone()
            });
        }
        let title = if it.name.is_empty() || it.path.ends_with(&it.name) {
            it.path.clone()
        } else {
            format!("{} · {}", it.path, it.name)
        };
        blocks.push(json!({
            "type": "search_result",
            "source": it.citation,
            "title": title,
            "content": texts.iter().map(|t| json!({"type": "text", "text": t})).collect::<Vec<_>>(),
            "citations": {"enabled": true},
        }));
        map.results.push(ResultMap {
            source: it.citation.clone(),
            path: it.path.clone(),
            commit: commit_of(&it.citation),
            blocks: spans,
            texts,
        });
    }
    (blocks, map)
}

/// The `native` field of a `context_pack` result: the blocks and, per block, its first and last line.
pub fn to_value(blocks: &[Value], map: &Map) -> Value {
    json!({
        "format": "anthropic.search_result",
        "blocks": blocks,
        "lines": map.results.iter().map(|r| &r.blocks).collect::<Vec<_>>(),
    })
}

/// Rebuilds the map from a `native` field, so a client holding only the result can resolve citations.
pub fn from_value(v: &Value) -> Result<Map, String> {
    let blocks = v["blocks"].as_array().ok_or("`blocks` is missing")?;
    let lines = v["lines"].as_array().ok_or("`lines` is missing")?;
    if blocks.len() != lines.len() {
        return Err("`blocks` and `lines` differ in length".into());
    }
    let mut results = Vec::new();
    for (b, l) in blocks.iter().zip(lines) {
        let spans: Vec<(u32, u32)> = serde_json::from_value(l.clone()).map_err(|e| e.to_string())?;
        let texts: Vec<String> = b["content"]
            .as_array()
            .map(|c| {
                c.iter()
                    .map(|t| t["text"].as_str().unwrap_or_default().to_string())
                    .collect()
            })
            .unwrap_or_default();
        if texts.len() != spans.len() {
            return Err("a result's blocks and lines differ in length".into());
        }
        let source = b["source"].as_str().unwrap_or_default();
        let path = source.rsplit_once('@').map(|(p, _)| p).unwrap_or(source);
        let path = path.rsplit_once(':').map(|(p, _)| p).unwrap_or(path);
        results.push(ResultMap {
            source: source.to_string(),
            path: path.to_string(),
            commit: commit_of(source),
            blocks: spans,
            texts,
        });
    }
    Ok(Map { results })
}

/// A resolved native citation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Resolved {
    /// The CeRAG citation of the cited lines, `path:start-end@commit`.
    pub citation: String,
    /// The cited text occurs in the cited blocks.
    pub grounded: bool,
}

/// Maps a `search_result_location` citation from a model's answer back to the lines it cites.
/// `end_block_index` is exclusive, as the API returns it. Refuses other citation types, indexes out of
/// range and empty ranges.
pub fn resolve(map: &Map, citation: &Value) -> Result<Resolved, String> {
    if citation["type"] != "search_result_location" {
        return Err(format!("not a search result citation: {}", citation["type"]));
    }
    let idx = |k: &str| {
        citation[k]
            .as_u64()
            .map(|v| v as usize)
            .ok_or_else(|| format!("`{k}` is missing"))
    };
    let r = map
        .results
        .get(idx("search_result_index")?)
        .ok_or("search_result_index is out of range")?;
    let (start, end) = (idx("start_block_index")?, idx("end_block_index")?);
    if start >= end || end > r.blocks.len() {
        return Err(format!(
            "blocks {start}..{end} are not within 0..{}",
            r.blocks.len()
        ));
    }
    let first = r.blocks[start].0;
    let last = r.blocks[end - 1].1;
    let cited = citation["cited_text"].as_str().unwrap_or_default();
    let joined = r.texts[start..end].join("\n");
    // Compared with runs of whitespace collapsed: models may re-wrap what they quote.
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let grounded = !cited.trim().is_empty() && (r.texts.is_empty() || norm(&joined).contains(&norm(cited)));
    // A single block is the whole item: its own citation is exact (`path:1`, `path@c`, `note:…`).
    if first == 0 || r.blocks.len() == 1 {
        return Ok(Resolved {
            citation: r.source.clone(),
            grounded,
        });
    }
    let at = if r.commit.is_empty() {
        String::new()
    } else {
        format!("@{}", r.commit)
    };
    Ok(Resolved {
        citation: format!("{}:{first}-{last}{at}", r.path),
        grounded,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Category;

    fn item(text: &str, start: u32, level: Level) -> PackItem {
        let n = text.lines().count() as u32;
        PackItem {
            citation: format!("src/a.rs:{start}-{}@abc1234", start + n - 1),
            id: None,
            path: "src/a.rs".into(),
            start_line: start,
            end_line: start + n - 1,
            kind: "function".into(),
            name: "parse".into(),
            level,
            category: Category::Seeds,
            reason: String::new(),
            tier: String::new(),
            rule: String::new(),
            trust: String::new(),
            text: text.into(),
            elided: Vec::new(),
            similar: Vec::new(),
            labels: Vec::new(),
            tokens: 0,
            score: 0.0,
        }
    }

    #[test]
    fn citations_of_blocks_map_back_to_lines_and_are_checked() {
        let text: String = (10..=29).map(|i| format!("line {i}\n")).collect();
        let items = [
            item(&text, 10, Level::Full),
            item("fn sig();", 50, Level::Signature),
        ];
        let (blocks, map) = anthropic(&items);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["source"], "src/a.rs:10-29@abc1234");
        assert_eq!(blocks[0]["title"], "src/a.rs · parse");
        assert_eq!(
            blocks[0]["content"].as_array().unwrap().len(),
            3,
            "8 + 8 + 4 lines"
        );
        assert!(blocks[0]["content"][0].get("citations").is_none());
        assert_eq!(blocks[0]["citations"]["enabled"], true);
        assert_eq!(map.results[0].blocks, vec![(10, 17), (18, 25), (26, 29)]);
        let round = from_value(&to_value(&blocks, &map)).unwrap();
        assert_eq!(round.results[0].texts, map.results[0].texts);
        assert_eq!(round, map);
        let c = json!({"type": "search_result_location", "search_result_index": 0, "start_block_index": 1,
                       "end_block_index": 3, "cited_text": "line 25\nline   26", "source": "src/a.rs:10-29@abc1234"});
        let r = resolve(&map, &c).unwrap();
        assert_eq!(r.citation, "src/a.rs:18-29@abc1234");
        assert!(r.grounded);
        let made_up = json!({"type": "search_result_location", "search_result_index": 0, "start_block_index": 0,
                             "end_block_index": 1, "cited_text": "line 99"});
        assert!(!resolve(&map, &made_up).unwrap().grounded);
        let sig = json!({"type": "search_result_location", "search_result_index": 1, "start_block_index": 0,
                         "end_block_index": 1, "cited_text": "fn sig();"});
        assert_eq!(
            resolve(&map, &sig).unwrap().citation,
            "src/a.rs:50-50@abc1234",
            "its own citation"
        );
        for bad in [
            json!({"type": "char_location"}),
            json!({"type": "search_result_location", "search_result_index": 5, "start_block_index": 0, "end_block_index": 1}),
            json!({"type": "search_result_location", "search_result_index": 0, "start_block_index": 2, "end_block_index": 2}),
            json!({"type": "search_result_location", "search_result_index": 0, "start_block_index": 0, "end_block_index": 4}),
        ] {
            assert!(resolve(&map, &bad).is_err(), "{bad}");
        }
    }
}
