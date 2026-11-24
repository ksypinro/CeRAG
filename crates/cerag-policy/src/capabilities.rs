//! Immutable run scope and delegated permissions.

use cerag_core::budget::Autonomy;
use std::collections::BTreeSet;

/// A role that may be exposed to a managed agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tool {
    /// Read the assigned workspace's status or diff.
    Workspace,
    /// Read one source file from the assigned workspace.
    Open,
    /// Apply a guarded edit in the assigned workspace.
    Edit,
    /// Ask for staged checks.
    Check,
    /// Request the host-controlled finalization path.
    RequestProposal,
}

impl Tool {
    /// Canonical tool name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Open => "open",
            Self::Edit => "edit",
            Self::Check => "check",
            Self::RequestProposal => "propose",
        }
    }

    /// Resolves the supported names and aliases before authorization.
    pub fn resolve(name: &str) -> Option<Self> {
        match name.strip_prefix("cerag_").unwrap_or(name) {
            "workspace" => Some(Self::Workspace),
            "open" => Some(Self::Open),
            "edit" => Some(Self::Edit),
            "check" => Some(Self::Check),
            "propose" => Some(Self::RequestProposal),
            _ => None,
        }
    }
}

/// An operation's exact tenant, repository, ref and workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// Tenant identity.
    pub tenant: String,
    /// Repository identity.
    pub repository: String,
    /// Bound ref or overlay.
    pub reference: String,
    /// Assigned workspace identity.
    pub workspace: String,
}

/// Permissions granted by a parent, blueprint or current policy.
#[derive(Debug, Clone)]
pub struct Grant {
    /// Operations in the allowlist.
    pub tools: BTreeSet<Tool>,
    /// Maximum autonomy.
    pub autonomy: Autonomy,
}

impl Grant {
    /// Intersects two grants, preserving only shared authority.
    pub fn intersect(&self, other: &Self) -> Self {
        Self {
            tools: self.tools.intersection(&other.tools).copied().collect(),
            autonomy: self.autonomy.min(other.autonomy),
        }
    }
}

/// A scoped, immutable grant. Delegation can only remove permissions.
#[derive(Debug, Clone)]
pub struct Capabilities {
    scope: Scope,
    grant: Grant,
    delegated: bool,
    readable: Option<BTreeSet<String>>,
}

impl Capabilities {
    /// Constructs the root from trusted scope, task and policy inputs.
    pub fn root(scope: Scope, task: &Grant, policy: &Grant) -> Self {
        Self {
            scope,
            grant: task.intersect(policy),
            delegated: false,
            readable: None,
        }
    }

    /// Attenuates the parent's effective permissions without accepting another scope.
    pub fn delegate(&self, requested: &Grant, policy: &Grant) -> Self {
        let mut grant = self.grant.intersect(requested).intersect(policy);
        // Delegates have no workspace-wide or mutation operations in BP-43.
        grant.tools.retain(|tool| *tool == Tool::Open);
        Self {
            scope: self.scope.clone(),
            grant,
            delegated: true,
            readable: self.readable.clone(),
        }
    }

    /// Narrows read permissions to an intersected set of exact workspace paths.
    pub fn restrict_reads(mut self, paths: BTreeSet<String>) -> Self {
        self.readable = Some(match self.readable {
            Some(prior) => prior.intersection(&paths).cloned().collect(),
            None => paths,
        });
        self
    }

    /// Checks the read scope for an exact path.
    pub fn allows_read(&self, path: &str) -> bool {
        self.readable.as_ref().is_none_or(|paths| paths.contains(path))
    }

    /// Whether this authority represents a delegate.
    pub fn delegated(&self) -> bool {
        self.delegated
    }

    /// The bound scope consulted during dispatch.
    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// The effective allowlist used for tool definitions.
    pub fn visible(&self) -> impl Iterator<Item = Tool> + '_ {
        self.grant
            .tools
            .iter()
            .copied()
            .filter(|t| self.allows(&self.scope, *t))
    }

    /// Authorizes one operation against the bound scope.
    pub fn allows(&self, scope: &Scope, tool: Tool) -> bool {
        self.scope == *scope
            && self.grant.tools.contains(&tool)
            && (!matches!(tool, Tool::Edit | Tool::RequestProposal) || self.grant.autonomy >= Autonomy::A2)
    }
}
