//! Goal-aware pruning (TOOL-065, BP-32): which lines of a long read to keep for a goal.
//!
//! The pruner here is local and lexical: no model. A range is cut into blocks at blank lines (long
//! blocks into windows of 30 lines); each block scores the goal's terms it holds, rarer terms across the
//! range counting more; the best blocks are kept with a line of context either side, with the head of
//! the range (its imports and declarations). Everything else becomes an elided region with its lines,
//! so line numbers and citations stay intact and the full text is one `open` call away. A model pruner
//! would plug in at the same place; it was not trialled in BP-32 (no model calls).

use std::collections::{HashMap, HashSet};

/// Ranges shorter than this are never pruned.
pub const MIN_LINES: usize = 60;
/// Lines of the range's head always kept.
const HEAD: usize = 12;
/// Longest block before it is cut into windows.
const WINDOW: usize = 30;

const STOP: &[&str] = &[
    "the", "and", "for", "with", "this", "that", "from", "into", "are", "was", "were", "has", "have", "not",
    "but", "its", "can", "will", "all", "any", "one", "use", "used", "uses", "when", "which", "where", "how",
    "what", "why", "who", "does", "should", "would", "could", "given", "return", "returns", "value", "new",
];

fn terms(s: &str) -> HashSet<String> {
    cerag_lexical::tokenize::text_tokens(s)
        .into_iter()
        .filter(|t| t.len() >= 3 && !STOP.contains(&t.as_str()))
        .collect()
}

/// The 1-based line spans of `lines` (which start at line `first`) to keep for `goal`, merged and in
/// order. Short ranges and goals without usable terms keep everything.
pub fn spans(lines: &[&str], first: u32, goal: &str) -> Vec<(u32, u32)> {
    let all = vec![(first, first + lines.len().saturating_sub(1) as u32)];
    let goal_terms = terms(goal);
    if lines.len() < MIN_LINES || goal_terms.is_empty() {
        return all;
    }
    // Blocks: [start, end) indexes into `lines`.
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        while i < lines.len() && lines[i].trim().is_empty() {
            i += 1;
        }
        let s = i;
        while i < lines.len() && !lines[i].trim().is_empty() && i - s < WINDOW {
            i += 1;
        }
        if i > s {
            blocks.push((s, i));
        }
    }
    let block_terms: Vec<HashSet<String>> = blocks
        .iter()
        .map(|(s, e)| terms(&lines[*s..*e].join("\n")))
        .collect();
    // Rarity across the range's blocks.
    let mut df: HashMap<&str, usize> = HashMap::new();
    for bt in &block_terms {
        for t in bt.iter().filter(|t| goal_terms.contains(*t)) {
            *df.entry(t.as_str()).or_default() += 1;
        }
    }
    let n = blocks.len() as f64;
    let scores: Vec<f64> = block_terms
        .iter()
        .map(|bt| {
            bt.iter()
                .filter_map(|t| df.get(t.as_str()))
                .map(|d| (1.0 + n / *d as f64).ln())
                .sum()
        })
        .collect();
    let best = scores.iter().cloned().fold(0.0, f64::max);
    if best <= 0.0 {
        return all;
    }
    // The best blocks: within a quarter of the best score, and at least the top six. (BP-32 measured a
    // first setting, half the best score and the top three, which kept the gold line 42% of the time:
    // docs/eval/bp32/pruning.md.)
    let mut order: Vec<usize> = (0..blocks.len()).collect();
    order.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]));
    let mut keep: Vec<usize> = order
        .iter()
        .copied()
        .filter(|&b| scores[b] >= best * 0.25)
        .collect();
    for &b in order.iter().take(6) {
        if scores[b] > 0.0 && !keep.contains(&b) {
            keep.push(b);
        }
    }
    let mut spans: Vec<(usize, usize)> = vec![(0, HEAD.min(lines.len()))];
    for b in keep {
        let (s, e) = blocks[b];
        spans.push((s.saturating_sub(1), (e + 1).min(lines.len())));
    }
    spans.sort();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in spans {
        match merged.last_mut() {
            // Gaps of a line or two are not worth a marker.
            Some(last) if s <= last.1 + 2 => last.1 = last.1.max(e),
            _ => merged.push((s, e)),
        }
    }
    merged
        .into_iter()
        .map(|(s, e)| (first + s as u32, first + e as u32 - 1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_head_and_the_blocks_about_the_goal() {
        let mut text: Vec<String> = vec!["use std::io;".into(), "use std::fs;".into(), String::new()];
        for i in 0..20 {
            text.push(format!("fn unrelated_{i}() {{"));
            text.push("    let x = 1;".into());
            text.push("}".into());
            text.push(String::new());
            if i == 13 {
                text.push("/// Retries the request with exponential backoff.".into());
                text.push("fn retry_with_backoff(call: F) {".into());
                text.push("    sleep(backoff);".into());
                text.push("}".into());
                text.push(String::new());
            }
        }
        let lines: Vec<&str> = text.iter().map(String::as_str).collect();
        let kept = spans(&lines, 1, "retry the request with backoff when it fails");
        let retry = lines.iter().position(|l| l.starts_with("fn retry_with")).unwrap() as u32 + 1;
        assert!(kept.iter().any(|(a, b)| *a <= retry && retry <= *b), "{kept:?}");
        assert_eq!(kept[0].0, 1, "the head is kept");
        let kept_lines: u32 = kept.iter().map(|(a, b)| b - a + 1).sum();
        assert!(
            kept_lines * 3 < lines.len() as u32,
            "most lines pruned: {kept_lines} of {}",
            lines.len()
        );
        // No usable goal, or a short range: everything.
        assert_eq!(spans(&lines, 1, "the and of"), vec![(1, lines.len() as u32)]);
        assert_eq!(spans(&lines[..20], 5, "retry"), vec![(5, 24)]);
    }
}
