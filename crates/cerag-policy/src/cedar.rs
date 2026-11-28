//! Strict Cedar subset used by the managed action gateway.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

const V1: &str = include_str!("../policies/v1.cedar");
const MAX_TOKENS: usize = 512;

/// Version of the built-in policy bundled with this binary.
pub const VERSION: &str = "v1";

/// The versioned policy used by managed runs and the proposer.
pub static MANAGED: LazyLock<Policy> =
    LazyLock::new(|| Policy::parse(V1).expect("bundled Cedar policy must be valid"));

/// Boolean and string attributes accepted by the Cedar subset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Attribute {
    /// A Boolean.
    Bool(bool),
    /// A string.
    String(String),
}

impl From<bool> for Attribute {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<&str> for Attribute {
    fn from(value: &str) -> Self {
        Self::String(value.into())
    }
}

/// A policy request entity and its attributes, assembled by trusted code.
pub struct Entity<'a> {
    kind: &'a str,
    id: &'a str,
    attributes: BTreeMap<&'a str, Attribute>,
}

impl<'a> Entity<'a> {
    /// Constructs an entity reference.
    pub fn new(kind: &'a str, id: &'a str) -> Self {
        Self {
            kind,
            id,
            attributes: BTreeMap::new(),
        }
    }

    /// Sets an attribute.
    pub fn with(mut self, name: &'a str, value: impl Into<Attribute>) -> Self {
        self.attributes.insert(name, value.into());
        self
    }
}

/// Recorded outcome, with all matching rules in policy order.
#[derive(Debug, PartialEq, Eq)]
pub struct Decision {
    /// Whether at least one permit matched and no forbids or evaluation errors occurred.
    pub allowed: bool,
    /// Matching permit and forbid identifiers.
    pub matching: Vec<String>,
    /// Rules responsible for a denial, including evaluation errors or default deny.
    pub denied_by: Vec<String>,
}

#[derive(Clone, Copy)]
enum Subject {
    Principal,
    Action,
    Resource,
}

impl Subject {
    fn parse(name: &str) -> Result<Self, String> {
        match name {
            "principal" => Ok(Self::Principal),
            "action" => Ok(Self::Action),
            "resource" => Ok(Self::Resource),
            _ => Err("expected principal, action or resource".into()),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Token<'a> {
    Word(&'a str),
    String(String),
    Punct(&'a str),
}

fn lex(mut input: &str) -> Result<Vec<Token<'_>>, String> {
    let mut tokens = Vec::new();
    while !input.is_empty() {
        input = input.trim_start();
        if input.is_empty() {
            break;
        }
        if let Some(comment) = input.strip_prefix("//") {
            input = comment.split_once('\n').map_or("", |(_, rest)| rest);
            continue;
        }
        if tokens.len() == MAX_TOKENS {
            return Err("Cedar policy exceeds token limit".into());
        }
        let byte = input.as_bytes()[0];
        if let Some(rest) = input.strip_prefix('"') {
            let mut chars = rest.char_indices();
            let mut value = String::new();
            loop {
                match chars.next() {
                    Some((index, '"')) => {
                        input = &rest[index + 1..];
                        break;
                    }
                    Some((_, '\\')) => match chars.next().map(|(_, c)| c) {
                        Some(c @ ('"' | '\\')) => value.push(c),
                        Some('n') => value.push('\n'),
                        Some('r') => value.push('\r'),
                        Some('t') => value.push('\t'),
                        _ => return Err("unsupported Cedar string escape".into()),
                    },
                    Some((_, c)) if !c.is_control() => value.push(c),
                    _ => return Err("unterminated Cedar string".into()),
                }
            }
            tokens.push(Token::String(value));
        } else if byte.is_ascii_alphabetic() || byte == b'_' {
            let end = input
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            tokens.push(Token::Word(&input[..end]));
            input = &input[end..];
        } else if let Some(punct) = [
            "==", "!=", "&&", "||", "::", "!", "@", "(", ")", "{", "}", ",", ".", ";",
        ]
        .into_iter()
        .find(|p| input.starts_with(p))
        {
            tokens.push(Token::Punct(punct));
            input = &input[punct.len()..];
        } else {
            return Err("unsupported Cedar token".into());
        }
    }
    Ok(tokens)
}

enum Atom {
    Literal(Attribute),
    Field(Subject, String),
}

enum Comparison {
    Equal,
    Different,
    Like,
}

enum Expr {
    Bool(Atom),
    Not(Box<Self>),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Compare(Atom, Comparison, Atom),
}

type Scope = [Option<(String, String)>; 3];

struct Rule {
    id: String,
    forbid: bool,
    scope: Scope,
    when: Option<Expr>,
}

struct Parser<'a>(std::iter::Peekable<std::vec::IntoIter<Token<'a>>>);

impl Parser<'_> {
    fn eat(&mut self, token: Token<'_>) -> bool {
        self.0.next_if(|next| *next == token).is_some()
    }

    fn expect(&mut self, token: Token<'_>) -> Result<(), String> {
        let expected = format!("{token:?}");
        self.eat(token)
            .then_some(())
            .ok_or_else(|| format!("expected {expected}"))
    }

    fn word(&mut self) -> Result<&str, String> {
        match self.0.next() {
            Some(Token::Word(word)) => Ok(word),
            _ => Err("expected Cedar identifier".into()),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        match self.0.next() {
            Some(Token::String(string)) => Ok(string),
            _ => Err("expected Cedar string".into()),
        }
    }

    fn atom(&mut self) -> Result<Atom, String> {
        match self.0.peek() {
            Some(Token::String(_)) => self.string().map(|s| Atom::Literal(Attribute::String(s))),
            _ => match self.word()? {
                "true" => Ok(Atom::Literal(true.into())),
                "false" => Ok(Atom::Literal(false.into())),
                subject => {
                    let subject = Subject::parse(subject)?;
                    self.expect(Token::Punct("."))?;
                    Ok(Atom::Field(subject, self.word()?.into()))
                }
            },
        }
    }

    fn term(&mut self) -> Result<Expr, String> {
        if self.eat(Token::Punct("!")) {
            return Ok(Expr::Not(Box::new(self.term()?)));
        }
        if self.eat(Token::Punct("(")) {
            let expr = self.or()?;
            self.expect(Token::Punct(")"))?;
            return Ok(expr);
        }
        let left = self.atom()?;
        if self.eat(Token::Punct("==")) {
            Ok(Expr::Compare(left, Comparison::Equal, self.atom()?))
        } else if self.eat(Token::Punct("!=")) {
            Ok(Expr::Compare(left, Comparison::Different, self.atom()?))
        } else if self.eat(Token::Word("like")) {
            Ok(Expr::Compare(
                left,
                Comparison::Like,
                Atom::Literal(Attribute::String(self.string()?)),
            ))
        } else {
            Ok(Expr::Bool(left))
        }
    }

    fn and(&mut self) -> Result<Expr, String> {
        let mut expr = self.term()?;
        while self.eat(Token::Punct("&&")) {
            expr = Expr::And(Box::new(expr), Box::new(self.term()?));
        }
        Ok(expr)
    }

    fn or(&mut self) -> Result<Expr, String> {
        let mut expr = self.and()?;
        while self.eat(Token::Punct("||")) {
            expr = Expr::Or(Box::new(expr), Box::new(self.and()?));
        }
        Ok(expr)
    }

    fn rule(&mut self) -> Result<Rule, String> {
        self.expect(Token::Punct("@"))?;
        self.expect(Token::Word("id"))?;
        self.expect(Token::Punct("("))?;
        let id = self.string()?;
        self.expect(Token::Punct(")"))?;
        let forbid = match self.word()? {
            "permit" => false,
            "forbid" => true,
            _ => return Err("expected permit or forbid".into()),
        };
        self.expect(Token::Punct("("))?;
        let mut scope = [None, None, None];
        for (index, subject) in ["principal", "action", "resource"].into_iter().enumerate() {
            if index != 0 {
                self.expect(Token::Punct(","))?;
            }
            self.expect(Token::Word(subject))?;
            if self.eat(Token::Punct("==")) {
                let kind = self.word()?.to_owned();
                self.expect(Token::Punct("::"))?;
                scope[index] = Some((kind, self.string()?));
            }
        }
        self.expect(Token::Punct(")"))?;
        let when = if self.eat(Token::Word("when")) {
            self.expect(Token::Punct("{"))?;
            let condition = self.or()?;
            self.expect(Token::Punct("}"))?;
            Some(condition)
        } else {
            None
        };
        self.expect(Token::Punct(";"))?;
        Ok(Rule {
            id,
            forbid,
            scope,
            when,
        })
    }
}

fn like(pattern: &str, string: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    if !pattern.contains('*') {
        return first == string;
    }
    let last = parts.next_back().unwrap_or_default();
    let Some(mut rest) = string.strip_prefix(first).and_then(|s| s.strip_suffix(last)) else {
        return false;
    };
    for part in parts {
        let Some((_, after)) = rest.split_once(part) else {
            return false;
        };
        rest = after;
    }
    true
}

impl Atom {
    fn evaluate<'a>(&'a self, entities: &[&'a Entity<'_>; 3]) -> Result<&'a Attribute, ()> {
        match self {
            Self::Literal(value) => Ok(value),
            Self::Field(subject, key) => entities[*subject as usize].attributes.get(key.as_str()).ok_or(()),
        }
    }
}

impl Expr {
    fn evaluate(&self, entities: &[&Entity<'_>; 3]) -> Result<bool, ()> {
        match self {
            Self::Bool(atom) => match atom.evaluate(entities)? {
                Attribute::Bool(value) => Ok(*value),
                Attribute::String(_) => Err(()),
            },
            Self::Not(expr) => Ok(!expr.evaluate(entities)?),
            Self::And(a, b) => Ok(a.evaluate(entities)? && b.evaluate(entities)?),
            Self::Or(a, b) => Ok(a.evaluate(entities)? || b.evaluate(entities)?),
            Self::Compare(a, op, b) => {
                let a = a.evaluate(entities)?;
                let b = b.evaluate(entities)?;
                match op {
                    Comparison::Equal => Ok(a == b),
                    Comparison::Different => Ok(a != b),
                    Comparison::Like => match (a, b) {
                        (Attribute::String(s), Attribute::String(p)) => Ok(like(p, s)),
                        _ => Err(()),
                    },
                }
            }
        }
    }
}

/// Parsed policy set.
pub struct Policy(Vec<Rule>);

impl Policy {
    /// Parses the supported Cedar syntax. Every statement requires a unique `@id`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut parser = Parser(lex(text)?.into_iter().peekable());
        let mut rules = Vec::new();
        let mut ids = BTreeSet::new();
        while parser.0.peek().is_some() {
            let rule = parser.rule()?;
            if rule.id.is_empty() || !ids.insert(rule.id.clone()) {
                return Err("empty or duplicate Cedar rule ID".into());
            }
            rules.push(rule);
        }
        Ok(Self(rules))
    }

    /// Evaluates a request. Errors in applicable rules fail closed.
    pub fn decide(&self, principal: &Entity<'_>, action: &Entity<'_>, resource: &Entity<'_>) -> Decision {
        let entities = [principal, action, resource];
        let mut matching = Vec::new();
        let mut denied_by = Vec::new();
        let mut permit = false;
        for rule in &self.0 {
            if !rule.scope.iter().zip(entities).all(|(scope, entity)| {
                scope
                    .as_ref()
                    .is_none_or(|(kind, id)| kind == entity.kind && id == entity.id)
            }) {
                continue;
            }
            match rule
                .when
                .as_ref()
                .map_or(Ok(true), |expr| expr.evaluate(&entities))
            {
                Ok(true) => {
                    matching.push(rule.id.clone());
                    if rule.forbid {
                        denied_by.push(rule.id.clone());
                    } else {
                        permit = true;
                    }
                }
                Ok(false) => {}
                Err(()) => denied_by.push(format!("{}:evaluation-error", rule.id)),
            }
        }
        if !permit && denied_by.is_empty() {
            denied_by.push("default-deny".into());
        }
        Decision {
            allowed: permit && denied_by.is_empty(),
            matching,
            denied_by,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn principal(id: &str, untrusted: bool, sensitive: bool) -> Entity<'_> {
        Entity::new("Service", id)
            .with("reads_untrusted", untrusted)
            .with("has_sensitive_access", sensitive)
            .with("capability", true)
            .with("authenticated", true)
            .with("subject", "pat")
    }

    fn action(id: &str, external: bool) -> Entity<'_> {
        Entity::new("Action", id)
            .with("external_effect", external)
            .with("write", true)
            .with("agent_tool", true)
            .with("operator_command", id == "rebase")
    }

    fn resource(branch: &str, valid: bool, disabled: bool) -> Entity<'_> {
        Entity::new("Repository", "owner/repo")
            .with("attestation_valid", valid)
            .with("branch", branch)
            .with("write_disabled", disabled)
            .with("code_owner", true)
            .with("elevated", true)
            .with("requester", "pat")
    }

    #[test]
    fn managed_policy_applies_every_rule_and_records_reasons() {
        let proposer = principal("proposer", false, true);
        let agent = principal("agent", true, false);
        let operator = principal("operator", false, false);
        let repo = resource("cerag/run", true, false);
        for (name, id) in [
            ("open_draft_pr", "verified-draft"),
            ("push", "verified-push"),
            ("draft_metadata", "verified-draft-metadata"),
        ] {
            let action = action(name, true);
            let decision = MANAGED.decide(&proposer, &action, &repo);
            assert!(decision.allowed);
            assert_eq!(decision.matching, [id]);
            assert_eq!(MANAGED.decide(&agent, &action, &repo).denied_by, ["default-deny"]);
            assert_eq!(
                MANAGED
                    .decide(&proposer, &action, &resource("main", true, false))
                    .denied_by,
                ["default-deny"]
            );
            assert_eq!(
                MANAGED
                    .decide(&proposer, &action, &resource("cerag/run", false, false))
                    .denied_by,
                ["default-deny"]
            );
            assert_eq!(
                MANAGED
                    .decide(&proposer, &action, &resource("cerag/run", true, true))
                    .denied_by,
                ["write-disabled"]
            );
            let tainted = principal("proposer", true, true);
            let denied = MANAGED.decide(&tainted, &action, &repo);
            assert_eq!(denied.matching, ["no-trifecta", id]);
            assert_eq!(denied.denied_by, ["no-trifecta"]);
        }
        assert_eq!(
            MANAGED.decide(&agent, &action("edit", false), &repo).matching,
            ["agent-capability"]
        );
        // Operator actions never arrive with the agent_tool attribute.
        let rebase = action("rebase", false).with("agent_tool", false);
        assert!(MANAGED.decide(&operator, &rebase, &repo).allowed);
        assert!(!MANAGED.decide(&agent, &rebase, &repo).allowed);
        let merge = action("approve_merge", true);
        assert!(!MANAGED.decide(&operator, &merge, &repo).allowed);
        let other = repo.with("requester", "sam");
        assert!(MANAGED.decide(&operator, &merge, &other).allowed);
        assert!(
            !MANAGED
                .decide(&operator, &merge, &other.with("code_owner", false))
                .allowed
        );
    }

    #[test]
    fn strict_syntax_short_circuit_and_wildcards() {
        let source = r#"
            // A comment.
            @id("test")
            permit (principal == Service::"agent", action, resource == Repository::"x")
            when { (true || principal.missing) && !false && action.method != "push"
                && action.method == "read" && action.url like "https://*.example/*" };
        "#;
        let principal = Entity::new("Service", "agent");
        let repo = Entity::new("Repository", "x");
        let action = Entity::new("Action", "read")
            .with("method", "read")
            .with("url", "https://docs.example/guide");
        assert!(
            Policy::parse(source)
                .unwrap()
                .decide(&principal, &action, &repo)
                .allowed
        );
        assert!(Policy::parse(&format!("{source}{source}")).is_err());
        assert!(Policy::parse(&source.replace(r#""read""#, r#""read"#)).is_err());
        assert!(
            Policy::parse(&source.replace("like \"https://*.example/*\"", "like action.method")).is_err()
        );
        assert_eq!(
            Policy::parse(&source.replace("true ||", "false ||"))
                .unwrap()
                .decide(&principal, &action, &repo)
                .denied_by,
            ["test:evaluation-error"]
        );
    }
}
