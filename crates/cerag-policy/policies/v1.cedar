// No session may combine untrusted input, sensitive access and external effects.
@id("no-trifecta")
forbid (principal, action, resource)
when { principal.reads_untrusted && principal.has_sensitive_access && action.external_effect };

@id("write-disabled")
forbid (principal, action, resource)
when { action.write && resource.write_disabled };

// Only the proposer may open pull requests, and only for verified patches on cerag/* branches.
@id("verified-draft")
permit (principal == Service::"proposer", action == Action::"open_draft_pr", resource)
when { resource.attestation_valid && resource.branch like "cerag/*" };

@id("verified-push")
permit (principal == Service::"proposer", action == Action::"push", resource)
when { resource.attestation_valid && resource.branch like "cerag/*" };

@id("verified-draft-metadata")
permit (principal == Service::"proposer", action == Action::"draft_metadata", resource)
when { resource.attestation_valid && resource.branch like "cerag/*" };

@id("agent-capability")
permit (principal == Service::"agent", action, resource)
when { action.agent_tool && principal.capability && !action.external_effect };

@id("operator-command")
permit (principal == Service::"operator", action, resource)
when { principal.authenticated && action.operator_command };

@id("code-owner-approval")
permit (principal == Service::"operator", action == Action::"approve_merge", resource)
when { principal.authenticated && resource.code_owner &&
       (!resource.elevated || principal.subject != resource.requester) };
