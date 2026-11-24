//! Attestations, authorship records and outer-loop CI events (BP-40: VER-090 to VER-092, VER-106,
//! VER-110; control C-44).
//!
//! - **Attestation:** an in-toto Statement v1 in a DSSE envelope, signed with Ed25519. The key is
//!   `$CERAG_HOME/keys/attestation.pk8` (owner-only); the public key is written next to every
//!   attestation, and `scripts/verify-attestation.sh` verifies with OpenSSL alone. The subject is the
//!   patch's SHA-256, so any change to the patch invalidates it (VER-092).
//! - **Authorship:** line-level attribution in `cerag-authorship/v1`, its digest in the attestation,
//!   optionally stored as a Git note.
//! - **Check run:** the attestation as a check payload (`check-run.json`) for the host to attach
//!   (VER-091); CERAG does not post it.
//! - **CI events:** host CI results returned to the run as events, at most two rounds (CHG-094).

use cerag_verify::attest::{self, Envelope, Signer};
use cerag_verify::authorship::{self, AgentPart};
use cerag_verify::report::Report;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use cerag_agent::ci::{CI_ROUNDS, valid_round};

fn value<'a>(args: &'a [&'a str], name: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1])
}

fn write(p: &Path, text: &str) -> Result<(), String> {
    std::fs::write(p, text).map_err(|e| format!("{}: {e}", p.display()))
}

fn keys() -> PathBuf {
    cerag_daemon::paths::home().join("keys")
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Writes the report, the authorship record, the signed attestation and the check payload.
pub(crate) fn finish(out: &Path, report: &Report, patch: &str, args: &[&str]) -> Result<(), String> {
    let report_text = serde_json::to_string_pretty(report).map_err(|e| e.to_string())?;
    write(&out.join("report.json"), &report_text)?;
    let run_id = value(args, "--run-id")
        .map(String::from)
        .unwrap_or_else(|| format!("verify-{}-{}", now(), &report.patch_blake3[..12]));
    let agent_patch = match value(args, "--agent-patch") {
        Some(p) => Some(std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?),
        None => None,
    };
    let part = AgentPart {
        agent_patch,
        agent: value(args, "--agent").unwrap_or("agent").to_string(),
        model: value(args, "--model").map(String::from),
        run_id: Some(run_id.clone()),
        human: value(args, "--human").unwrap_or("human author").to_string(),
        all_agent: args.contains(&"--all-agent"),
    };
    let record = authorship::attribute(
        &report.base_commit,
        patch,
        &cerag_verify::patch::parse(patch),
        &part,
    );
    let record_text = serde_json::to_string_pretty(&record).map_err(|e| e.to_string())?;
    write(&out.join("authorship.json"), &record_text)?;
    if let Some(commit) = value(args, "--note-commit") {
        let repo = PathBuf::from(value(args, "--repo").unwrap_or("."));
        authorship::write_note(&repo, commit, &record)?;
        println!("authorship: git note on {commit} ({})", authorship::NOTES_REF);
    }
    let mut models = report.advanced.models.clone();
    if let Some(m) = value(args, "--model") {
        models.insert(0, m.to_string());
    }
    let statement = attest::statement(
        report,
        report_text.as_bytes(),
        patch.as_bytes(),
        &run_id,
        value(args, "--generation"),
        &models,
        Some(&attest::sha256(record_text.as_bytes())),
    );
    let signer = Signer::load_or_create(&keys())?;
    let envelope = signer.sign(&statement);
    write(
        &out.join("attestation.intoto.json"),
        &serde_json::to_string_pretty(&envelope).map_err(|e| e.to_string())?,
    )?;
    let pem = std::fs::read_to_string(keys().join("attestation.pub.pem")).map_err(|e| e.to_string())?;
    write(&out.join("attestation.pub.pem"), &pem)?;
    let conclusion = match report.verdict {
        cerag_verify::Verdict::Pass => "success",
        cerag_verify::Verdict::Fail => "failure",
        cerag_verify::Verdict::NotVerified => "neutral",
    };
    let not_verified: Vec<String> = report
        .advanced
        .not_verified
        .iter()
        .filter(|s| s.label == cerag_verify::uncertainty::Label::NotVerified)
        .map(|s| format!("- {}: {}", s.area, s.text))
        .collect();
    let check = json!({
        "name": "cerag/verification",
        "conclusion": conclusion,
        "external_id": run_id,
        "output": {
            "title": format!("CERAG verification: {:?}", report.verdict),
            "summary": format!("Patch sha256 {} on {}; attestation key {}. A code owner's review is required{}.", attest::sha256(patch.as_bytes()), report.base_commit, signer.keyid(), if report.advanced.human_security_review_required { ", and a security review" } else { "" }),
            "text": format!("{}\n\nNot verified:\n{}", report.summary(), not_verified.join("\n")),
        }
    });
    write(
        &out.join("check-run.json"),
        &serde_json::to_string_pretty(&check).map_err(|e| e.to_string())?,
    )?;
    println!(
        "attestation: {} (key {})",
        out.join("attestation.intoto.json").display(),
        signer.keyid()
    );
    Ok(())
}

/// `cerag verify attest-verify --attestation FILE --patch FILE [--key PEM] [--report FILE]`.
pub(crate) fn verify(args: &[&str]) -> Result<ExitCode, String> {
    let (Some(a), Some(p)) = (value(args, "--attestation"), value(args, "--patch")) else {
        return Err(
            "usage: cerag verify attest-verify --attestation FILE --patch FILE [--key PEM] [--report FILE]"
                .into(),
        );
    };
    let env: Envelope = serde_json::from_str(&std::fs::read_to_string(a).map_err(|e| format!("{a}: {e}"))?)
        .map_err(|e| format!("{a}: {e}"))?;
    let key_path = value(args, "--key")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(a).with_file_name("attestation.pub.pem"));
    let pem = std::fs::read_to_string(&key_path).map_err(|e| format!("{}: {e}", key_path.display()))?;
    let raw = attest::raw_from_pem(&pem).ok_or("the key is not an Ed25519 public key in PEM")?;
    let patch = std::fs::read(p).map_err(|e| format!("{p}: {e}"))?;
    match attest::verify(&env, &raw, &patch) {
        Ok(st) => {
            if let Some(r) = value(args, "--report") {
                let bytes = std::fs::read(r).map_err(|e| format!("{r}: {e}"))?;
                if st["predicate"]["report_sha256"].as_str() != Some(attest::sha256(&bytes).as_str()) {
                    println!("INVALID: {r} is not the report this attestation signed");
                    return Ok(ExitCode::from(1));
                }
            }
            println!(
                "valid: verdict {} on base {}, run {}",
                st["predicate"]["verdict"], st["predicate"]["base_commit"], st["predicate"]["run_id"]
            );
            Ok(ExitCode::SUCCESS)
        }
        Err(e) => {
            println!("INVALID: {e}");
            Ok(ExitCode::from(1))
        }
    }
}

/// `cerag verify ci-event --run ID --round N --status passed|failed [--pr REF] [--log FILE] [--events FILE]`:
/// a host CI result returned to the run as an event (VER-110), within the round bound (CHG-094).
pub(crate) fn ci_event(args: &[&str]) -> Result<ExitCode, String> {
    let usage = "usage: cerag verify ci-event --run ID --round N --status passed|failed [--pr REF] [--log FILE] [--events FILE]";
    let (Some(run), Some(round), Some(status)) = (
        value(args, "--run"),
        value(args, "--round"),
        value(args, "--status"),
    ) else {
        return Err(usage.into());
    };
    let round: u32 = round.parse().map_err(|_| "--round takes a number")?;
    if !valid_round(round) {
        return Err(format!("CI round must be between 1 and {CI_ROUNDS}"));
    }
    if !matches!(status, "passed" | "failed") {
        return Err(usage.into());
    }
    let excerpt = match value(args, "--log") {
        Some(l) if status == "failed" => {
            let text = std::fs::read_to_string(l).map_err(|e| format!("{l}: {e}"))?;
            let hash = blake3::hash(text.as_bytes()).to_hex()[..16].to_string();
            Some(cerag_verify::extras::distill(
                &text,
                &format!("{l}#blake3:{hash}"),
                40,
                4096,
            ))
        }
        _ => None,
    };
    let action = match (status, round) {
        ("passed", _) => "done",
        (_, r) if r < CI_ROUNDS => "retry",
        _ => "escalate",
    };
    let event = json!({
        "type": "ci_result",
        "at": now(),
        "run_id": run,
        "pr": value(args, "--pr"),
        "round": round,
        "bound": CI_ROUNDS,
        "status": status,
        "action": action,
        "excerpt": excerpt,
    });
    let events = value(args, "--events")
        .map(PathBuf::from)
        .unwrap_or_else(|| cerag_daemon::paths::home().join("verify").join("ci-events.jsonl"));
    if let Some(d) = events.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&events)
        .map_err(|e| format!("{}: {e}", events.display()))?;
    writeln!(f, "{event}").map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&event).map_err(|e| e.to_string())?
    );
    Ok(match action {
        "escalate" => ExitCode::from(3),
        _ => ExitCode::SUCCESS,
    })
}
