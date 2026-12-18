//! Research-stage retrieval with a chat model (BP-56). Each technique is behind the ablation gate and
//! off by default; its decision record is in `docs/eval/bp56/`.
//!
//! - [`listwise`]: reasoning-aware reranking (RET-065). The model sees a bounded, numbered candidate set
//!   inside an explicit token budget, may reason briefly about which files a multi-hop or "why"
//!   question needs together, and answers with an order. It never sees more than
//!   [`Budget::max_candidates`] candidates, each cut to [`Budget::doc_chars`] characters.
//! - [`decompose`]: query decomposition (RET-068). A long change request or issue becomes at most
//!   [`MAX_SUBQUERIES`] focused queries whose results are fused with the original's.
//! - [`hypothetical`]: model-written hypothetical code as a query (RET-068's comparison arm). Its rarest
//!   identifiers are searched for, never the code itself.
//!
//! Every call goes through the [`Gateway`]: the repository's external-processing mode, redaction, the
//! spend cap and the cost meter apply as for any other model call.

use crate::gateway::{Caller, Gateway};
use crate::{ChatProvider, ChatRequest, Message, ModelError};

/// Most focused queries a decomposition returns.
pub const MAX_SUBQUERIES: usize = 4;

/// Longest focused query kept, in characters.
const SUBQUERY_CHARS: usize = 200;

/// Longest hypothetical code kept, in characters.
const HYPOTHETICAL_CHARS: usize = 2_000;

/// The explicit budget of one reasoning rerank (RET-065).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// Candidates shown to the model; the rest keep their order below them.
    pub max_candidates: usize,
    /// Characters of each candidate shown.
    pub doc_chars: usize,
    /// Estimated input tokens allowed; candidates are dropped from the end until the prompt fits.
    pub max_input_tokens: u64,
    /// Output tokens allowed, reasoning included.
    pub max_output_tokens: u32,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            max_candidates: 20,
            doc_chars: 1_200,
            max_input_tokens: 12_000,
            max_output_tokens: 800,
        }
    }
}

const RERANK_SYSTEM: &str = "You rank code search results for a developer's question.\n\
First think briefly (at most five sentences) about what the question needs: which code defines the \
behaviour, and which other files must be read with it to answer (callers, configuration, the place an \
error is raised).\n\
Then end with exactly one line of the form\n\
ORDER: 4, 1, 9\n\
listing candidate numbers from most to least useful. List only candidates that help; leave the rest out.";

const DECOMPOSE_SYSTEM: &str = "You split a change request or bug report into short, focused code-search \
queries.\n\
Write at most four queries, one per line, each starting with \"- \". Each names one thing to find: a \
function, a file, an error message, a configuration key, or a behaviour in a few words. Reuse the \
identifiers, file names and error text the request contains. No other text.";

const HYPOTHETICAL_SYSTEM: &str = "You write the code that a fix or implementation of a request would most \
likely change, as it might appear in the repository: function and class names, calls and error \
messages included. At most 40 lines. Code only, no explanation.";

fn chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// The prompt of a listwise rerank: the query and the numbered candidates that fit the budget, and how
/// many fitted.
pub fn rerank_prompt(query: &str, docs: &[String], budget: &Budget) -> (String, usize) {
    let mut shown = docs.len().min(budget.max_candidates);
    loop {
        let mut p = format!("Question:\n{}\n\nCandidates:\n", chars(query, 4_000));
        for (i, d) in docs[..shown].iter().enumerate() {
            p.push_str(&format!("\n[{}]\n{}\n", i + 1, chars(d, budget.doc_chars)));
        }
        let est = crate::adapters::estimate_tokens(&[p.clone(), RERANK_SYSTEM.to_string()]);
        if est <= budget.max_input_tokens || shown <= 1 {
            return (p, shown);
        }
        shown -= 1;
    }
}

/// The candidate numbers (1-based) of the last `ORDER:` line, in range and without repeats.
pub fn parse_order(text: &str, shown: usize) -> Option<Vec<usize>> {
    let line = text
        .lines()
        .rev()
        .map(|l| l.trim().trim_matches('*').trim())
        .find(|l| l.to_ascii_uppercase().starts_with("ORDER:"))?;
    let mut out: Vec<usize> = Vec::new();
    for tok in line[6..].split(|c: char| !c.is_ascii_digit()) {
        if let Ok(n) = tok.parse::<usize>()
            && (1..=shown).contains(&n)
            && !out.contains(&n)
        {
            out.push(n);
        }
    }
    Some(out)
}

/// Scores in input order from a listwise order: listed candidates first in the model's order, then the
/// shown candidates it left out, then candidates beyond the budget, each group in its input order.
pub fn scores_from_order(order: &[usize], shown: usize, total: usize) -> Vec<f32> {
    let mut scores = vec![0.0f32; total];
    let top = (2 * total + 2) as f32;
    for (pos, n) in order.iter().enumerate() {
        scores[n - 1] = top - pos as f32;
    }
    for (i, s) in scores.iter_mut().enumerate() {
        if *s == 0.0 {
            // Unlisted: below every listed candidate, in input order; beyond the budget lower still.
            let base = if i < shown { total as f32 } else { 0.0 };
            *s = base + (total - i) as f32 / (total as f32 + 1.0);
        }
    }
    scores
}

fn caller_for(caller: &Caller, task: &str) -> Caller {
    let mut c = caller.clone();
    c.task_class = Some(task.into());
    c
}

/// Reasoning-aware listwise reranking (RET-065): a score per document, in input order (higher is
/// better). An answer without an `ORDER:` line is an error, so the caller keeps its own order.
pub fn listwise(
    gateway: &Gateway,
    chat: &dyn ChatProvider,
    caller: &Caller,
    query: &str,
    docs: &[String],
    budget: &Budget,
) -> Result<Vec<f32>, ModelError> {
    if docs.len() <= 1 {
        return Ok(vec![1.0; docs.len()]);
    }
    let (prompt, shown) = rerank_prompt(query, docs, budget);
    let req = ChatRequest {
        system: RERANK_SYSTEM.into(),
        messages: vec![Message {
            role: "user".into(),
            content: prompt,
        }],
        tools: Vec::new(),
        max_tokens: budget.max_output_tokens,
    };
    let resp = gateway.complete(chat, &caller_for(caller, "search.reason"), &req)?;
    let order = parse_order(&resp.text, shown).ok_or_else(|| {
        ModelError::Provider(format!(
            "the reranking answer has no ORDER line: {:?}",
            chars(&resp.text, 120)
        ))
    })?;
    Ok(scores_from_order(&order, shown, docs.len()))
}

/// The focused queries of a decomposition answer: lines starting with `- `, `* ` or a number, trimmed,
/// without repeats or the original query, at most [`MAX_SUBQUERIES`].
pub fn parse_subqueries(text: &str, original: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in text.lines() {
        let l = l.trim();
        let body = if let Some(b) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
            b
        } else {
            let digits = l.chars().take_while(char::is_ascii_digit).count();
            match l[digits..]
                .strip_prefix(". ")
                .or_else(|| l[digits..].strip_prefix(") "))
            {
                Some(b) if digits > 0 => b,
                _ => continue,
            }
        };
        let q = chars(
            body.trim().trim_matches('"').trim_matches('`').trim(),
            SUBQUERY_CHARS,
        )
        .to_string();
        if q.is_empty()
            || q.eq_ignore_ascii_case(original.trim())
            || out.iter().any(|o| o.eq_ignore_ascii_case(&q))
        {
            continue;
        }
        out.push(q);
        if out.len() == MAX_SUBQUERIES {
            break;
        }
    }
    out
}

/// Query decomposition (RET-068): at most [`MAX_SUBQUERIES`] focused queries for a long request.
pub fn decompose(
    gateway: &Gateway,
    chat: &dyn ChatProvider,
    caller: &Caller,
    query: &str,
) -> Result<Vec<String>, ModelError> {
    let req = ChatRequest {
        system: DECOMPOSE_SYSTEM.into(),
        messages: vec![Message {
            role: "user".into(),
            content: chars(query, 6_000).to_string(),
        }],
        tools: Vec::new(),
        max_tokens: 200,
    };
    let resp = gateway.complete(chat, &caller_for(caller, "search.decompose"), &req)?;
    Ok(parse_subqueries(&resp.text, query))
}

/// The code of a hypothetical-code answer: fenced blocks' contents if any, else the whole answer, at
/// most [`HYPOTHETICAL_CHARS`] characters.
pub fn parse_code(text: &str) -> String {
    let mut code = String::new();
    let mut inside = false;
    let mut fenced = false;
    for l in text.lines() {
        if l.trim_start().starts_with("```") {
            inside = !inside;
            fenced = true;
            continue;
        }
        if inside {
            code.push_str(l);
            code.push('\n');
        }
    }
    let code = if fenced { code } else { text.to_string() };
    chars(code.trim(), HYPOTHETICAL_CHARS).to_string()
}

/// Hypothetical code for a request (RET-068): what the change would likely touch, as code.
pub fn hypothetical(
    gateway: &Gateway,
    chat: &dyn ChatProvider,
    caller: &Caller,
    query: &str,
) -> Result<String, ModelError> {
    let req = ChatRequest {
        system: HYPOTHETICAL_SYSTEM.into(),
        messages: vec![Message {
            role: "user".into(),
            content: chars(query, 6_000).to_string(),
        }],
        tools: Vec::new(),
        max_tokens: 600,
    };
    let resp = gateway.complete(chat, &caller_for(caller, "search.hypothetical"), &req)?;
    Ok(parse_code(&resp.text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_order_line_wins_and_bad_numbers_are_dropped() {
        let text = "Thinking: ORDER: 9\n[3] defines it\n**ORDER: 3, 1, 3, 12, 0, 2**";
        assert_eq!(parse_order(text, 5), Some(vec![3, 1, 2]));
        assert_eq!(parse_order("no order here", 5), None);
    }

    #[test]
    fn listed_candidates_lead_then_unlisted_then_those_beyond_the_budget() {
        let s = scores_from_order(&[3, 1], 4, 6);
        let mut idx: Vec<usize> = (0..6).collect();
        idx.sort_by(|a, b| s[*b].total_cmp(&s[*a]));
        assert_eq!(idx, vec![2, 0, 1, 3, 4, 5]);
    }

    #[test]
    fn the_prompt_drops_candidates_until_it_fits_the_budget() {
        let docs: Vec<String> = (0..30)
            .map(|i| format!("doc {i} {}", "word ".repeat(400)))
            .collect();
        let b = Budget {
            max_input_tokens: 3_000,
            ..Budget::default()
        };
        let (p, shown) = rerank_prompt("why", &docs, &b);
        assert!((1..20).contains(&shown), "{shown}");
        assert!(crate::adapters::estimate_tokens(&[p]) <= 3_000);
        let (_, all) = rerank_prompt("why", &docs, &Budget::default());
        assert_eq!(all, 20);
    }

    #[test]
    fn subqueries_are_bulleted_or_numbered_lines_without_repeats() {
        let text = "Here are queries:\n- parse_config\n* `ConfigError` raised\n1. parse_config\n2) where the \
                    timeout default is set\n- fix the bug\n- one more\n- and another";
        assert_eq!(
            parse_subqueries(text, "fix the bug"),
            vec![
                "parse_config",
                "ConfigError` raised",
                "where the timeout default is set",
                "one more"
            ]
        );
    }

    #[test]
    fn code_comes_from_fences_when_there_are_any() {
        assert_eq!(
            parse_code("Sure:\n```python\ndef f():\n    pass\n```\nDone"),
            "def f():\n    pass"
        );
        assert_eq!(parse_code("fn main() {}"), "fn main() {}");
    }
}
