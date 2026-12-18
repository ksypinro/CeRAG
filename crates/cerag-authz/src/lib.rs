//! Identity, permission mirroring and query-time read scopes (BP-24).
//!
//! - [`token`]: access-token validation for the OAuth 2.1 resource server (TOOL-044, SEC-084).
//! - [`identity`]: tokens become users, services or operators, with their code-host logins (SEC-020).
//! - [`acl`]: mirrored repository permissions and break-glass grants (SEC-021, SEC-027, SEC-028).
//! - [`access`]: the read scope of each call, with revocation and live checks (SEC-022, SEC-024).
//! - [`audit`]: the append-only, hash-chained audit log (SEC-070 to SEC-072).
//! - [`paths`]: path-level permissions and audiences inside a repository (SEC-025).
//! - [`limit`]: limits per identity and tenant, and alert counters (SEC-052, SEC-073).
//! - [`pseudonym`]: author pseudonymisation (ING-047, SEC-067).
//! - [`pins`]: pinned tool definitions of third-party MCP servers (SEC-082).
//!
//! Nothing here holds a bearer token after validation: [`identity::Identity`] has no token field, so no
//! layer below the HTTP edge can forward one (TOOL-044).

pub mod access;
pub mod acl;
pub mod audit;
pub mod b64;
pub mod broker;
pub mod identity;
pub mod limit;
pub mod paths;
pub mod pins;
pub mod pseudonym;
pub mod token;

pub use access::{Decision, LiveCheck, PathScope, ReadScope, Resolver};
pub use acl::{AuthzStore, Grant, MemoryStore, RepoAccess, StoreError, Visibility};
pub use audit::{AuditLog, Event as AuditEvent, Record as AuditRecord};
pub use identity::{AuthConfig, Identity, IssuerConfig, Kind};
pub use paths::{Audience, PathRule, PathRules};
pub use pseudonym::Pseudonymiser;
