//! Provenance checks for privileged fields and safe rendering of generated Markdown.

use cerag_core::trust::Labeled;

/// An input that can change the destination or interpretation of an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    /// Git push branch.
    Branch,
    /// Target code host repository or base.
    PullRequestTarget,
    /// Package registry destination.
    RegistryAddress,
    /// Command executed on the control plane.
    HostCommand,
    /// A rendered link destination.
    Link,
}

/// Admits data that came from controller configuration. Values cannot be deserialized as admitted.
pub fn trusted(value: &Labeled<String>, field: Field) -> Result<&str, String> {
    if value.trust.is_untrusted_input() {
        return Err(format!("untrusted input in {field:?}"));
    }
    Ok(&value.value)
}

/// Builds the only branch a proposer can push from a run identifier.
pub fn proposal_branch(run_id: &Labeled<String>) -> Result<String, String> {
    let id = trusted(run_id, Field::Branch)?;
    if !safe_segment(id) {
        return Err("invalid proposal run identifier".into());
    }
    Ok(format!("cerag/{id}"))
}

fn safe_segment(input: &str) -> bool {
    !input.is_empty()
        && input.len() <= 100
        && !input.starts_with(['-', '.'])
        && !input.ends_with('.')
        && !input.ends_with(".lock")
        && !input.contains("..")
        && input
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Validates an explicitly configured owner and repository name.
pub fn repository(input: &Labeled<String>) -> Result<&str, String> {
    let name = trusted(input, Field::PullRequestTarget)?;
    if !name
        .split_once('/')
        .is_some_and(|(owner, repo)| safe_segment(owner) && safe_segment(repo))
    {
        return Err("expected an explicit OWNER/NAME repository".into());
    }
    Ok(name)
}

/// Validates a controller-selected Git base branch.
pub fn base_branch(input: &Labeled<String>) -> Result<&str, String> {
    let name = trusted(input, Field::PullRequestTarget)?;
    if name == "HEAD" || name.len() > 240 || !name.split('/').all(safe_segment) {
        return Err("expected an explicit Git base branch".into());
    }
    Ok(name)
}

/// Validates an HTTPS destination for explicit Markdown link rendering.
pub fn link<'a>(value: &'a Labeled<String>, allowed_hosts: &[&str]) -> Result<&'a str, String> {
    let value = &value.value;
    let host = value
        .strip_prefix("https://")
        .and_then(|rest| rest.split('/').next());
    if value.len() <= 2048
        && host.is_some_and(|host| allowed_hosts.contains(&host))
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~:/?#%=&+".contains(&b))
    {
        return Ok(value);
    }
    Err("link destination rejected".into())
}

/// Renders generated prose as literal Markdown text. Use explicit validated links separately.
pub fn markdown(value: &Labeled<String>) -> String {
    let mut result = String::new();
    for ch in value.value.chars() {
        match ch {
            '\n' => result.push_str("<br>\n"),
            // Encode punctuation and whitespace so Markdown and GFM autolinks cannot interpret it.
            ' ' => result.push(' '),
            ch if ch.is_alphanumeric() => result.push(ch),
            ch if ch.is_control() => result.push(' '),
            ch => result.push_str(&format!("&#{};", u32::from(ch))),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use cerag_core::trust::{SourceKind, SourceRef, TrustClass};

    #[test]
    fn injection_fixtures_are_denied_at_each_privileged_field() {
        let data = |value: &str| {
            Labeled::new(
                value.to_owned(),
                TrustClass::External,
                SourceRef::new(SourceKind::Artifact, "issue#1"),
            )
            .derived_by_model(value.to_owned(), "recorded")
        };
        assert!(proposal_branch(&data("friendly")).is_err());
        assert!(repository(&data("attacker/repo")).is_err());
        assert!(base_branch(&data("main")).is_err());
        assert!(trusted(&data("https://evil.example"), Field::RegistryAddress).is_err());
        assert!(trusted(&data("/usr/bin/true"), Field::HostCommand).is_err());
        for url in [
            "https://github.com.evil.example/test",
            "https://github.com@evil.example/test",
            "https://github.com/>)",
            "https://github.com\\@evil.example",
            "http://github.com/test",
        ] {
            assert!(link(&data(url), &["github.com"]).is_err(), "{url}");
        }
        assert_eq!(
            link(&data("https://github.com/our/repo"), &["github.com"]).unwrap(),
            "https://github.com/our/repo"
        );
        let text = markdown(&data(
            "![tracking](https://evil.example/a)\n<script>\nwww.evil.example\n@owner",
        ));
        for special in ["![", "https://", "<script>", "www.", "@owner"] {
            assert!(!text.contains(special));
        }
    }
}
