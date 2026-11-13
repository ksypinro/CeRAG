//! Code-aware tokenisation (RET-012).
//!
//! Identifiers are indexed whole and as subtokens split on case changes, underscores, hyphens, digits and
//! dots, all lower-cased: `parseHTTPRequest2` gives `parsehttprequest2`, `parse`, `http`, `request`, `2`.
//! Natural-language fields (documentation and comments) also get a light English stemmer. Language
//! keywords are kept and down-weighted at query time, not removed.

/// Splits an identifier into lower-case subtokens.
pub fn subtokens(ident: &str) -> Vec<String> {
    let chars: Vec<char> = ident.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if !cur.is_empty() {
            out.push(cur.to_lowercase());
            cur.clear();
        }
    };
    for i in 0..chars.len() {
        let c = chars[i];
        if c == '_' || c == '-' || c == '.' || c == '$' {
            flush(&mut cur, &mut out);
            continue;
        }
        if let Some(&prev) = cur.chars().last().as_ref() {
            let next = chars.get(i + 1).copied();
            let boundary = (prev.is_lowercase() && c.is_uppercase())
                || (prev.is_alphabetic() && c.is_ascii_digit())
                || (prev.is_ascii_digit() && c.is_alphabetic())
                // `HTTPRequest`: the last capital of a run starts the next word.
                || (prev.is_uppercase() && c.is_uppercase() && next.is_some_and(|n| n.is_lowercase()));
            if boundary {
                flush(&mut cur, &mut out);
            }
        }
        cur.push(c);
    }
    flush(&mut cur, &mut out);
    out
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Identifiers in `text`, as (byte offset, identifier).
pub fn identifiers(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut iter = text.char_indices().peekable();
    std::iter::from_fn(move || {
        loop {
            let (start, c) = iter.next()?;
            if !is_ident_start(c) {
                if c.is_ascii_digit() {
                    while iter.peek().is_some_and(|(_, c)| is_ident_char(*c)) {
                        iter.next();
                    }
                }
                continue;
            }
            let mut end = start + c.len_utf8();
            while let Some(&(i, c)) = iter.peek() {
                if !is_ident_char(c) {
                    break;
                }
                end = i + c.len_utf8();
                iter.next();
            }
            return Some((start, &text[start..end]));
        }
    })
}

/// Code tokens: every identifier whole, plus its subtokens when it has more than one.
pub fn code_tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (_, id) in identifiers(text) {
        let whole = id.to_lowercase();
        let subs = subtokens(id);
        if subs.len() > 1 {
            out.extend(subs.into_iter().filter(|s| s != &whole));
        }
        out.push(whole);
    }
    out
}

/// Natural-language tokens: lower-cased words, stemmed, plus code tokens for identifiers in prose.
pub fn text_tokens(text: &str) -> Vec<String> {
    code_tokens(text).into_iter().map(|t| stem(&t)).collect()
}

/// A light English stemmer for documentation and comments. Related forms meet at one stem:
/// `parse`, `parses`, `parsed`, `parsing` all give `pars`; `retry`, `retries`, `retried` give `retry`.
pub fn stem(w: &str) -> String {
    if w.len() <= 3 || !w.is_ascii() {
        return w.to_string();
    }
    let mut s = w.to_string();
    for (suffix, keep) in [
        ("ies", "y"),
        ("ied", "y"),
        ("sses", "ss"),
        ("ing", ""),
        ("ed", ""),
        ("es", ""),
        ("s", ""),
    ] {
        if let Some(base) = w.strip_suffix(suffix) {
            let ok = base.len() >= 3
                && match suffix {
                    "es" => base.ends_with(['s', 'x', 'z']) || base.ends_with("ch") || base.ends_with("sh"),
                    "s" => !base.ends_with('s') && !base.ends_with('u'),
                    _ => true,
                };
            if ok {
                s = format!("{base}{keep}");
                break;
            }
        }
    }
    if s.len() > 3 && s.ends_with('e') {
        s.pop();
    }
    s
}

/// Keywords common to the supported languages, down-weighted in ranking (RET-012).
pub fn is_keyword(t: &str) -> bool {
    matches!(
        t,
        "if" | "else"
            | "for"
            | "while"
            | "do"
            | "return"
            | "function"
            | "func"
            | "fn"
            | "def"
            | "class"
            | "struct"
            | "enum"
            | "interface"
            | "public"
            | "private"
            | "protected"
            | "static"
            | "const"
            | "let"
            | "var"
            | "val"
            | "new"
            | "this"
            | "self"
            | "import"
            | "from"
            | "export"
            | "package"
            | "use"
            | "using"
            | "namespace"
            | "true"
            | "false"
            | "null"
            | "nil"
            | "none"
            | "void"
            | "int"
            | "string"
            | "bool"
            | "try"
            | "catch"
            | "throw"
            | "throws"
            | "async"
            | "await"
            | "impl"
            | "pub"
            | "mut"
            | "type"
            | "the"
            | "a"
            | "an"
            | "of"
            | "to"
            | "in"
            | "is"
            | "and"
            | "or"
            | "not"
    )
}

/// Camel-case abbreviation of an identifier: the first letter of each subtoken, `HttpServerConfig` gives `hsc`.
pub fn abbreviation(ident: &str) -> String {
    subtokens(ident).iter().filter_map(|s| s.chars().next()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtokens_split_on_case_digits_and_separators() {
        assert_eq!(subtokens("parseHTTPRequest2"), ["parse", "http", "request", "2"]);
        assert_eq!(subtokens("snake_case-and.dots"), ["snake", "case", "and", "dots"]);
        assert_eq!(subtokens("XMLParser"), ["xml", "parser"]);
        assert_eq!(subtokens("x"), ["x"]);
        assert_eq!(subtokens("__init__"), ["init"]);
        assert_eq!(abbreviation("HttpServerConfig"), "hsc");
    }

    #[test]
    fn tokens_and_stemming() {
        let t = code_tokens("let userId = getUserById(id2);");
        for w in ["let", "userid", "user", "id", "getuserbyid", "get", "by", "id2"] {
            assert!(t.contains(&w.to_string()), "{w} missing from {t:?}");
        }
        for group in [
            ["parse", "parses", "parsed", "parsing"],
            ["file", "files", "file", "files"],
            ["retry", "retries", "retried", "retry"],
        ] {
            let stems: Vec<String> = group.iter().map(|w| stem(w)).collect();
            assert!(stems.windows(2).all(|w| w[0] == w[1]), "{group:?} -> {stems:?}");
        }
        assert_eq!(stem("classes"), stem("class"));
        assert_eq!(stem("status"), "status");
        let ids: Vec<&str> = identifiers("a1 2b _c $d é").map(|(_, s)| s).collect();
        assert_eq!(ids, ["a1", "_c", "$d", "é"]);
    }
}
