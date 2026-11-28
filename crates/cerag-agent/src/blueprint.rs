//! Versioned YAML blueprints validated against the lifecycle.

use cerag_policy::capabilities::Tool;
use serde::Deserialize;
use std::collections::BTreeSet;

/// Default defect blueprint.
pub const FIX_DEFECT: &str = include_str!("../blueprints/fix-defect.yaml");
/// Default general-change blueprint.
pub const GENERAL_CHANGE: &str = include_str!("../blueprints/general-change.yaml");

/// Defect blueprint with reviewed planning evidence and an intent stage.
pub const FIX_DEFECT_V2: &str = include_str!("../blueprints/fix-defect-v2.yaml");
/// General-change blueprint with reviewed planning evidence and an intent stage.
pub const GENERAL_CHANGE_V2: &str = include_str!("../blueprints/general-change-v2.yaml");

/// A controller-owned action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Validate the structured plan.
    ValidatePlan,
    /// Create the run workspace.
    CreateWorkspace,
    /// Load conventions through trusted sources.
    LoadConventions,
    /// Format the current candidate.
    Format,
    /// Run preliminary checks.
    Check,
    /// Run all applicable independent verification.
    Verify,
    /// Compare the verified candidate to the task and plan.
    Intent,
    /// Prepare a local proposal.
    Propose,
}

/// Contract for an agent node's typed output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Output {
    /// The proposed plan.
    Plan,
    /// A test reproduction or an explicit explanation.
    Reproduction,
    /// The candidate is ready for checks.
    Edit,
    /// Review of the candidate diff.
    SelfReview,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    id: String,
    kind: Kind,
    #[serde(rename = "do")]
    action: Option<Action>,
    goal: Option<String>,
    output: Option<Output>,
    on_fail: Option<String>,
    max_loops: Option<u32>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Deterministic,
    Agent,
}

/// A checked versioned blueprint.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Blueprint {
    /// Blueprint identity.
    pub blueprint: String,
    /// Schema version.
    pub version: u32,
    tools: Vec<String>,
    nodes: Vec<Node>,
}

#[derive(Debug, PartialEq, Eq)]
enum Stage {
    Host(Action),
    Agent(Output),
}

impl Blueprint {
    /// Parses and validates the success path and bounded repair edges.
    pub fn parse(yaml: &str) -> Result<Self, String> {
        let bp: Self = serde_norway::from_str(yaml).map_err(|e| e.to_string())?;
        if !matches!(bp.version, 1 | 2) || !matches!(bp.blueprint.as_str(), "fix-defect" | "general-change") {
            return Err("unsupported blueprint or version".into());
        }
        let tools = bp
            .tools
            .iter()
            .map(|name| Tool::resolve(name).ok_or_else(|| format!("unknown tool {name}")))
            .collect::<Result<BTreeSet<_>, _>>()?;
        if tools.len() != bp.tools.len() {
            return Err("duplicate blueprint tools".into());
        }
        let mut mandatory = vec![
            Stage::Agent(Output::Plan),
            Stage::Host(Action::ValidatePlan),
            Stage::Host(Action::CreateWorkspace),
            Stage::Host(Action::LoadConventions),
            Stage::Agent(Output::Edit),
            Stage::Host(Action::Format),
            Stage::Host(Action::Check),
            Stage::Agent(Output::SelfReview),
            Stage::Host(Action::Verify),
        ];
        if bp.version == 2 {
            mandatory.push(Stage::Host(Action::Intent));
        }
        mandatory.push(Stage::Host(Action::Propose));
        let mut stages = Vec::new();
        let mut ids = BTreeSet::new();
        let mut repair = None;
        let mut reproduced = false;
        for node in &bp.nodes {
            if node.id.is_empty() || !ids.insert(&node.id) {
                return Err("missing or duplicate node id".into());
            }
            let stage = match (&node.kind, node.action, node.goal.as_deref(), node.output) {
                (Kind::Deterministic, Some(action), None, None) => Stage::Host(action),
                (Kind::Agent, None, Some(goal), Some(output)) if !goal.trim().is_empty() => {
                    Stage::Agent(output)
                }
                _ => return Err(format!("invalid fields on node {}", node.id)),
            };
            match (&stage, &node.on_fail, node.max_loops) {
                (Stage::Host(Action::Check | Action::Verify), Some(target), Some(bound))
                    if (1..=32).contains(&bound) && repair == Some(target.as_str()) => {}
                (Stage::Host(Action::Intent), Some(target), Some(1))
                    if bp.version == 2 && node.id == "intent" && repair == Some(target.as_str()) => {}
                (stage, None, None) if *stage != Stage::Host(Action::Intent) => {}
                _ => return Err(format!("invalid repair edge on node {}", node.id)),
            }
            if stage == Stage::Agent(Output::Edit) {
                repair = Some(node.id.as_str());
            }
            if stage == Stage::Agent(Output::Reproduction) {
                if bp.blueprint != "fix-defect" || reproduced || stages.len() != 4 {
                    return Err("invalid reproduction node".into());
                }
                reproduced = true;
            } else {
                stages.push(stage);
            }
        }
        if stages != mandatory || (bp.blueprint == "fix-defect" && !reproduced) {
            return Err("blueprint bypasses or reorders mandatory stages".into());
        }
        Ok(bp)
    }

    /// Authorized tools listed by the blueprint.
    pub fn tools(&self) -> BTreeSet<Tool> {
        self.tools.iter().filter_map(|name| Tool::resolve(name)).collect()
    }

    /// Tighter limit for a configured check, verify or intent repair edge.
    pub fn repair_limit(&self, action: Action) -> Option<u32> {
        self.nodes
            .iter()
            .find(|node| node.action == Some(action))
            .and_then(|node| node.max_loops)
    }
}
