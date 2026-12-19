//! `cerag verify judges` (BP-40: VER-074, VER-101, VER-108, EVAL-033): every judge scored on its
//! labelled set, with the review and equivalence models reached through the model gateway.
//!
//! - **Equivalence judges** (execution and model) on the hand-labelled mutant set.
//! - **The review model** on the seeded corpus: case-level precision and recall, and false
//!   findings per clean change (reviewer burden).
//!
//! The model approval is narrow: OpenRouter may receive generation requests for the synthetic
//! corpus fixtures and the labelled mutant set only (public data; decided 2026-11-21 for BP-40),
//! under a spend cap kept in a ledger file.

use cerag_models::adapters::openai::OpenAi;
use cerag_models::adapters::openrouter;
use cerag_models::gateway::{Approval, Caller, EnvKeys, Gateway, Register, SpendCap};
use cerag_models::{ChatRequest, DataClass, Message, ModelInfo, ModelKind, Quantization, Similarity};
use cerag_verify::judges::{self, Chat, ExecutionJudge, ModelEquivalence};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The default judge model: cheap, read from OpenRouter's public list on 2026-11-21.
pub(crate) const MODEL: &str = "anthropic/claude-haiku-5.5";

/// Known prices (USD per million tokens in, out), as listed on 2026-11-21; DeepSeek's re-read on 2026-12-18,
/// when BP-58's smoke run found the provider charging $0.48 for output, not $0.199.
pub(crate) fn price(id: &str) -> Option<(f64, f64)> {
    match id {
        "anthropic/claude-haiku-5.5" => Some((0.10, 0.50)),
        "deepseek/deepseek-v4.1-flash" => Some((0.05, 0.48)),
        "openai/gpt-6-luna" => Some((0.10, 0.50)),
        _ => None,
    }
}

/// A chat model through the gateway, as the verifier's [`Chat`].
pub(crate) struct GatewayChat {
    gateway: Gateway,
    model: OpenAi,
    caller: Caller,
    max_tokens: u32,
    /// Calls made.
    pub calls: usize,
    /// Calls that failed.
    pub failures: usize,
}

impl Chat for GatewayChat {
    fn complete(&mut self, prompt: &str) -> Result<String, String> {
        self.calls += 1;
        let req = ChatRequest {
            system: "You are a careful software verification assistant. Follow the requested answer format exactly.".into(),
            messages: vec![Message { role: "user".into(), content: prompt.into() }],
            tools: vec![],
            max_tokens: self.max_tokens,
        };
        let mut last = String::new();
        for attempt in 0..3 {
            match self.gateway.complete(&self.model, &self.caller, &req) {
                Ok(r) => return Ok(r.text),
                Err(e) => {
                    last = e.to_string();
                    if last.contains("spend cap") || last.contains("Refused") || last.contains("refus") {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_secs(2 << attempt));
                }
            }
        }
        self.failures += 1;
        Err(last)
    }
}

/// The BP-40 gateway: OpenRouter approved for generation on synthetic fixtures only, capped.
pub(crate) fn chat(model_id: &str, cap: Arc<SpendCap>) -> Result<GatewayChat, String> {
    let (gateway, model) = openrouter_chat(
        model_id,
        cap,
        "project owner, BP-40 (judges on synthetic corpus fixtures only, $0.50 cap)",
        "2026-11-21",
    )?;
    Ok(GatewayChat {
        gateway,
        model,
        caller: Caller {
            tenant: "local".into(),
            repo: "cerag-verify-corpus".into(),
            task_class: Some("verify-judges".into()),
            task_id: None,
        },
        max_tokens: 2500,
        calls: 0,
        failures: 0,
    })
}

/// A capped gateway approving OpenRouter for generation, and the chat model `model_id` at its recorded
/// price.
pub(crate) fn openrouter_chat(
    model_id: &str,
    cap: Arc<SpendCap>,
    approved_by: &str,
    approved_on: &str,
) -> Result<(Gateway, OpenAi), String> {
    let (pin, pout) = price(model_id).ok_or_else(|| format!("{model_id}: no recorded price; use {MODEL}"))?;
    let register = Register::new([Approval {
        provider: openrouter::PROVIDER.into(),
        data_class: DataClass::InferenceAllowed,
        approved_by: approved_by.into(),
        approved_on: approved_on.into(),
    }]);
    let gateway = Gateway::new(
        register,
        Arc::new(EnvKeys),
        Arc::new(|_: &Caller| cerag_core::config::ExternalProcessing::InferenceAllowed),
    )
    .with_cap(cap);
    let base = std::env::var("CERAG_OPENROUTER_BASE").unwrap_or_else(|_| openrouter::BASE.to_string());
    let endpoint = openrouter::endpoint(&base).map_err(|e| e.to_string())?;
    let info = ModelInfo {
        provider: openrouter::PROVIDER.into(),
        id: model_id.into(),
        version: "2026-11-21".into(),
        kind: ModelKind::Chat,
        dimensions: vec![],
        max_input_tokens: 200_000,
        query_instruction: None,
        document_instruction: None,
        similarity: Similarity::Cosine,
        quantization: vec![Quantization::F32],
        usd_per_mtok_in: Some(pin),
        usd_per_mtok_out: Some(pout),
        data_class: DataClass::InferenceAllowed,
    };
    Ok((gateway, OpenAi::new(endpoint, info)))
}

fn value<'a>(args: &'a [&'a str], name: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1])
}

fn write(p: &Path, text: &str) -> Result<(), String> {
    std::fs::write(p, text).map_err(|e| format!("{}: {e}", p.display()))
}

fn pct(x: Option<f64>) -> String {
    x.map(|v| format!("{:.1}%", v * 100.0))
        .unwrap_or_else(|| "n/a".into())
}

/// `cerag verify judges --out DIR [--model ID | --no-model] [--cap USD] [--ledger FILE] [--only NAME]`.
pub(crate) fn run(args: &[&str]) -> Result<std::process::ExitCode, String> {
    let out = PathBuf::from(value(args, "--out").ok_or("--out DIR is required")?);
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let use_model = !args.contains(&"--no-model");
    let model_id = value(args, "--model").unwrap_or(MODEL);
    let limit: f64 = value(args, "--cap")
        .unwrap_or("0.5")
        .parse()
        .map_err(|_| "--cap takes dollars")?;
    let ledger = PathBuf::from(
        value(args, "--ledger")
            .map(String::from)
            .unwrap_or_else(|| out.join("spend.jsonl").display().to_string()),
    );
    let cap = Arc::new(SpendCap::new(limit, Some(ledger.clone())).map_err(|e| format!("spend ledger: {e}"))?);
    let spent_before = cap.spent();
    let mut runner = crate::verify_cmd::runner()?;

    // Equivalence judges.
    eprintln!("cerag verify judges: execution equivalence judge");
    let exec = judges::score_equivalence(&mut ExecutionJudge, &mut runner);
    let mut chat_backend = if use_model {
        Some(chat(model_id, cap.clone())?)
    } else {
        None
    };
    let model_eq = match chat_backend.as_mut() {
        Some(c) => {
            eprintln!("cerag verify judges: model equivalence judge ({model_id})");
            let mut j = ModelEquivalence {
                chat: c,
                model: model_id.into(),
            };
            Some(judges::score_equivalence(&mut j, &mut runner))
        }
        None => None,
    };

    // The review model on the corpus.
    let mut review = None;
    let mut rows = Vec::new();
    if let Some(c) = chat_backend.as_mut() {
        let fixtures = std::env::temp_dir().join(format!("cerag-verify-judges-fx-{}", std::process::id()));
        let work = std::env::temp_dir().join(format!("cerag-verify-judges-{}", std::process::id()));
        let registry = cerag_verify::corpus::recorded_registry();
        let only = value(args, "--only");
        let mut cases = Vec::new();
        let mut gated = Vec::new();
        for case in cerag_verify::corpus::cases() {
            if only.is_some_and(|o| !case.name.contains(o)) {
                continue;
            }
            eprintln!("cerag verify judges: review {}", case.name);
            let (res, report) = cerag_verify::corpus::run_case_reviewed(
                &case,
                &fixtures,
                &work,
                &mut runner,
                &registry,
                Some((c, model_id)),
                0,
            )?;
            let defect = case.class != cerag_verify::corpus::Class::Clean;
            let flagged = report
                .advanced
                .reviewed
                .then(|| judges::flags(&report.advanced.review));
            let n = report.advanced.review.len();
            cases.push((defect, flagged, n));
            // Cases whose deterministic verdict was a pass: there the review is the only signal.
            if report.verdict == cerag_verify::Verdict::Pass {
                gated.push((defect, flagged, n));
            }
            rows.push(json!({ "case": res.name, "class": res.class, "defect": defect, "verdict": report.verdict, "reviewed": report.advanced.reviewed, "flagged": flagged, "findings": report.advanced.review, "unreadable": report.advanced.review_unreadable }));
        }
        let _ = std::fs::remove_dir_all(&fixtures);
        let _ = std::fs::remove_dir_all(&work);
        let (all, burden) = judges::score_review(model_id, &cases);
        let (passing, passing_burden) = judges::score_review(model_id, &gated);
        review = Some(
            json!({ "all_cases": all, "burden_per_clean_change": burden, "where_gates_passed": passing, "burden_where_gates_passed": passing_burden, "cases": cases.len(), "cases_where_gates_passed": gated.len() }),
        );
    }
    let spent = cap.spent() - spent_before;
    let summary = json!({
        "threshold": judges::MIN_PRECISION,
        "model": use_model.then_some(model_id),
        "equivalence": { "set_size": judges::equivalence_set().len(), "execution": exec, "model": model_eq },
        "review": review,
        "calls": chat_backend.as_ref().map(|c| c.calls),
        "failures": chat_backend.as_ref().map(|c| c.failures),
        "spend_usd": (spent * 1e6).round() / 1e6,
        "ledger": ledger.display().to_string(),
    });
    write(
        &out.join("judges.json"),
        &serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?,
    )?;
    if !rows.is_empty() {
        write(
            &out.join("review-cases.json"),
            &serde_json::to_string_pretty(&rows).map_err(|e| e.to_string())?,
        )?;
    }
    let mut md = String::from(
        "| Judge | Set | TP | FP | FN | TN | Unknown | Precision | Recall | May block |\n|---|---|---|---|---|---|---|---|---|---|\n",
    );
    let mut line = |set: &str, s: &judges::Score| {
        md.push_str(&format!(
            "| {} | {set} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            s.judge,
            s.tp,
            s.fp,
            s.fn_,
            s.tn,
            s.unknown,
            pct(s.precision),
            pct(s.recall),
            if s.may_block { "yes" } else { "no" }
        ))
    };
    line("equivalence (22 mutants)", &exec);
    if let Some(m) = &model_eq {
        line("equivalence (22 mutants)", m);
    }
    if let Some(r) = &review {
        for (k, set) in [
            ("all_cases", "review: corpus, all cases"),
            ("where_gates_passed", "review: cases the gates passed"),
        ] {
            if let Ok(s) = serde_json::from_value::<judges::Score>(r[k].clone()) {
                line(set, &s);
            }
        }
        md.push_str(&format!(
            "\nReviewer burden: {:.2} findings per clean change.\n",
            r["burden_per_clean_change"].as_f64().unwrap_or(0.0)
        ));
    }
    md.push_str(&format!(
        "\nSpend: ${spent:.4} (cap ${limit:.2}, ledger {}).\n",
        ledger.display()
    ));
    write(&out.join("judges.md"), &md)?;
    print!("{md}");
    Ok(std::process::ExitCode::SUCCESS)
}
