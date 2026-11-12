//! Task classes, budgets, autonomy levels and effective-context ceilings.
//!
//! The numbers here are the machine-readable form of `docs/contract.md` Sections 1, 3 and 7. The
//! control plane enforces them: the tool gateway checks tool calls and retrieved tokens, the model
//! gateway checks model tokens and cost, and the run orchestrator checks wall-clock time.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt;

/// The six task classes of the engineering contract (CON-001).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
pub enum TaskClass {
    /// Search and navigation.
    T1,
    /// Explanation.
    T2,
    /// Impact analysis.
    T3,
    /// Review.
    T4,
    /// Debugging.
    T5,
    /// Code change. The only class that writes (CON-002).
    T6,
}

impl TaskClass {
    /// All classes in order.
    pub const ALL: [TaskClass; 6] = [Self::T1, Self::T2, Self::T3, Self::T4, Self::T5, Self::T6];

    /// Human-readable name.
    pub fn name(self) -> &'static str {
        match self {
            Self::T1 => "search and navigation",
            Self::T2 => "explanation",
            Self::T3 => "impact analysis",
            Self::T4 => "review",
            Self::T5 => "debugging",
            Self::T6 => "code change",
        }
    }

    /// Whether the class may write. Only T6 may (CON-002).
    pub fn writes(self) -> bool {
        self == Self::T6
    }
}

impl fmt::Display for TaskClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

/// What a retrieved-token budget is counted over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenScope {
    /// Each tool call separately.
    PerCall,
    /// The whole task.
    PerTask,
    /// Each model turn (rolling budget for long tasks).
    PerModelTurn,
}

/// One budget. `None` means no limit has been set yet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Budget {
    /// Latency target in milliseconds, where the class has one.
    pub latency_ms: Option<u64>,
    /// Maximum number of tool calls.
    pub tool_calls: u32,
    /// Maximum retrieved tokens, counted over [`Budget::retrieved_tokens_scope`].
    pub retrieved_tokens: u64,
    /// What `retrieved_tokens` is counted over.
    pub retrieved_tokens_scope: TokenScope,
    /// Maximum model tokens. Unset until BP-04 measures real usage.
    pub model_tokens: Option<u64>,
    /// Maximum wall-clock time in seconds.
    pub wall_clock_s: u64,
    /// Maximum cost in US dollars. Unset until BP-04 measures real usage.
    pub cost_usd: Option<f64>,
}

/// The default and the maximum budget for a class (CON-020).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BudgetLimits {
    /// Applied when nothing overrides it.
    pub default: Budget,
    /// The ceiling for repository overrides.
    pub max: Budget,
}

/// The contract's budget table (`docs/contract.md` Section 3).
pub fn contract_limits(class: TaskClass) -> BudgetLimits {
    use TokenScope::*;
    // (latency ms, tool calls default, max, retrieved tokens default, max, scope, wall clock s)
    let (latency, calls_d, calls_m, tok_d, tok_m, scope, wall) = match class {
        TaskClass::T1 => (Some(1_000), 3, 10, 2_000, 8_000, PerCall, 30),
        TaskClass::T2 => (Some(30_000), 10, 25, 16_000, 48_000, PerTask, 180),
        TaskClass::T3 => (Some(60_000), 15, 40, 24_000, 64_000, PerTask, 300),
        TaskClass::T4 => (Some(180_000), 25, 60, 32_000, 96_000, PerTask, 600),
        TaskClass::T5 => (Some(600_000), 40, 100, 48_000, 128_000, PerTask, 1_800),
        TaskClass::T6 => (None, 80, 250, 150_000, 150_000, PerModelTurn, 3_600),
    };
    let make = |calls, tokens| Budget {
        latency_ms: latency,
        tool_calls: calls,
        retrieved_tokens: tokens,
        retrieved_tokens_scope: scope,
        model_tokens: None,
        wall_clock_s: wall,
        cost_usd: None,
    };
    BudgetLimits {
        default: make(calls_d, tok_d),
        max: make(calls_m, tok_m),
    }
}

/// A repository's budget override for one class. Unset fields keep the contract default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BudgetOverride {
    /// Maximum tool calls; at most the contract maximum.
    pub tool_calls: Option<u32>,
    /// Maximum retrieved tokens; at most the contract maximum.
    pub retrieved_tokens: Option<u64>,
    /// Maximum wall-clock time in seconds; at most the contract maximum.
    pub wall_clock_s: Option<u64>,
    /// Maximum model tokens. No contract maximum yet.
    pub model_tokens: Option<u64>,
    /// Maximum cost in US dollars. No contract maximum yet.
    pub cost_usd: Option<f64>,
}

/// An override that breaks the contract.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetError {
    /// The class whose override is invalid.
    pub class: TaskClass,
    /// The field, for example `tool_calls`.
    pub field: &'static str,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for BudgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "budgets.{}.{}: {}", self.class, self.field, self.message)
    }
}

fn check<T: PartialOrd + fmt::Display + Copy>(
    class: TaskClass,
    field: &'static str,
    value: Option<T>,
    zero: T,
    max: Option<T>,
    errors: &mut Vec<BudgetError>,
) {
    let Some(v) = value else { return };
    if v <= zero {
        errors.push(BudgetError {
            class,
            field,
            message: format!("must be greater than {zero}"),
        });
    }
    if let Some(m) = max
        && v > m
    {
        errors.push(BudgetError {
            class,
            field,
            message: format!("{v} exceeds the contract maximum of {m}"),
        });
    }
}

/// Applies an override to the contract default, rejecting values outside the contract.
pub fn effective_budget(class: TaskClass, o: &BudgetOverride) -> Result<Budget, Vec<BudgetError>> {
    let limits = contract_limits(class);
    let mut errors = Vec::new();
    check(
        class,
        "tool_calls",
        o.tool_calls,
        0,
        Some(limits.max.tool_calls),
        &mut errors,
    );
    check(
        class,
        "retrieved_tokens",
        o.retrieved_tokens,
        0,
        Some(limits.max.retrieved_tokens),
        &mut errors,
    );
    check(
        class,
        "wall_clock_s",
        o.wall_clock_s,
        0,
        Some(limits.max.wall_clock_s),
        &mut errors,
    );
    check(class, "model_tokens", o.model_tokens, 0, None, &mut errors);
    check(class, "cost_usd", o.cost_usd, 0.0, None, &mut errors);
    if !errors.is_empty() {
        return Err(errors);
    }
    let d = limits.default;
    Ok(Budget {
        tool_calls: o.tool_calls.unwrap_or(d.tool_calls),
        retrieved_tokens: o.retrieved_tokens.unwrap_or(d.retrieved_tokens),
        wall_clock_s: o.wall_clock_s.unwrap_or(d.wall_clock_s),
        model_tokens: o.model_tokens.or(d.model_tokens),
        cost_usd: o.cost_usd.or(d.cost_usd),
        ..d
    })
}

/// The initial effective-context ceiling for a model family: the smaller of half the advertised
/// window and 120,000 tokens (CON-070). The context-rot test recalibrates it per family.
pub fn initial_context_ceiling(advertised_window: u64) -> u64 {
    (advertised_window / 2).min(120_000)
}

/// Autonomy levels (CON-072). No level merges without human review.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub enum Autonomy {
    /// Answers only (T1 to T5).
    #[default]
    A0,
    /// Proposes a plan and a diff in the developer's session; the developer applies changes.
    A1,
    /// Edits in a sandboxed workspace and opens a draft pull request on request.
    A2,
    /// Runs unattended from a ticket or chat message for allow-listed task types.
    A3,
    /// Runs campaigns across many repositories.
    A4,
}

impl Autonomy {
    /// What a person must do at this level.
    pub fn human_involvement(self) -> &'static str {
        match self {
            Self::A0 => "none beyond asking",
            Self::A1 => "the developer applies changes",
            Self::A2 => "review before merge",
            Self::A3 => "review before merge; task types allow-listed",
            Self::A4 => "campaign owner approval, per-repository review, a halt rule",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_never_exceed_maximums() {
        for c in TaskClass::ALL {
            let l = contract_limits(c);
            assert!(l.default.tool_calls <= l.max.tool_calls, "{c}");
            assert!(l.default.retrieved_tokens <= l.max.retrieved_tokens, "{c}");
            assert!(l.default.wall_clock_s <= l.max.wall_clock_s, "{c}");
        }
    }

    #[test]
    fn contract_table_values() {
        let t1 = contract_limits(TaskClass::T1);
        assert_eq!((t1.default.tool_calls, t1.max.tool_calls), (3, 10));
        assert_eq!(t1.default.retrieved_tokens_scope, TokenScope::PerCall);
        let t6 = contract_limits(TaskClass::T6);
        assert_eq!(
            (t6.default.tool_calls, t6.max.tool_calls, t6.max.wall_clock_s),
            (80, 250, 3_600)
        );
        assert!(TaskClass::T6.writes() && !TaskClass::T5.writes());
    }

    #[test]
    fn overrides_within_and_beyond_the_contract() {
        let ok = BudgetOverride {
            tool_calls: Some(9),
            ..Default::default()
        };
        assert_eq!(effective_budget(TaskClass::T1, &ok).unwrap().tool_calls, 9);
        let too_many = BudgetOverride {
            tool_calls: Some(11),
            wall_clock_s: Some(0),
            ..Default::default()
        };
        let errs = effective_budget(TaskClass::T1, &too_many).unwrap_err();
        assert_eq!(errs.len(), 2);
        assert_eq!(
            errs[0].to_string(),
            "budgets.T1.tool_calls: 11 exceeds the contract maximum of 10"
        );
    }

    #[test]
    fn context_ceiling() {
        assert_eq!(initial_context_ceiling(200_000), 100_000);
        assert_eq!(initial_context_ceiling(1_000_000), 120_000);
    }
}
