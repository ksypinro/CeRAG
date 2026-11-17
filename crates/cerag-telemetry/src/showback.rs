//! The cost attribution pipeline (BP-27: NFR-050, NFR-051, CON-022, CON-023).
//!
//! - **Ledger.** With `CERAG_COST_LEDGER` set to a directory, every cost the meter records is appended
//!   to `<dir>/<process>.jsonl` with its time. Many processes write to one directory (a shared
//!   volume, or files collected by the log pipeline); the reader merges them.
//! - **Showback.** A month's costs per tenant, by repository, task class and kind, with the mean per
//!   task, and how much of it rests on unknown prices.
//! - **Budgets (CON-022).** Monthly budgets per tenant, optional budgets per repository and a maximum
//!   per request, each within the tenant's. Alerts at 50%, 80% and 100% of a budget, and when the
//!   month's spend so far projects past it.
//! - **Reconciliation.** Totals per provider (price-reference prefix) and month against the provider's
//!   invoice lines, within a tolerance. Records with unknown prices are reported, never counted as zero.
//!
//! Cost per accepted change is BP-51's.

use crate::cost::{CostKind, CostRecord};
use crate::explain::date;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// One ledger line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// When (Unix seconds).
    pub ts: u64,
    /// The cost.
    #[serde(flatten)]
    pub record: CostRecord,
}

/// The month (`YYYY-MM`, UTC) of a Unix time.
pub fn month(ts: u64) -> String {
    date(ts)[..7].to_string()
}

/// Appends entries to a process's file in a ledger directory.
#[derive(Debug)]
pub struct Ledger {
    path: PathBuf,
    file: Mutex<Option<std::fs::File>>,
}

impl Ledger {
    /// This process's file in `dir`.
    pub fn new(dir: &Path) -> Self {
        let name = format!(
            "{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        Self {
            path: dir.join(name),
            file: Mutex::new(None),
        }
    }

    /// Appends one entry.
    pub fn append(&self, e: &Entry) -> std::io::Result<()> {
        let mut f = self.file.lock().unwrap_or_else(|e| e.into_inner());
        if f.is_none() {
            if let Some(d) = self.path.parent() {
                std::fs::create_dir_all(d)?;
            }
            *f = Some(
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)?,
            );
        }
        let line = serde_json::to_string(e).map_err(std::io::Error::other)?;
        f.as_mut()
            .expect("opened")
            .write_all(format!("{line}\n").as_bytes())
    }
}

/// The process's ledger, from `CERAG_COST_LEDGER`; `None` when unset.
pub fn global() -> Option<&'static Ledger> {
    static GLOBAL: OnceLock<Option<Ledger>> = OnceLock::new();
    GLOBAL
        .get_or_init(|| {
            let dir = std::env::var_os("CERAG_COST_LEDGER").filter(|d| !d.is_empty())?;
            Some(Ledger::new(Path::new(&dir)))
        })
        .as_ref()
}

/// Every entry in a ledger directory (all processes), oldest first. Unreadable lines are skipped and
/// counted.
pub fn read(dir: &Path) -> std::io::Result<(Vec<Entry>, usize)> {
    let mut out = Vec::new();
    let mut bad = 0;
    for f in std::fs::read_dir(dir)?.flatten() {
        if f.path().extension().is_none_or(|x| x != "jsonl") {
            continue;
        }
        for line in std::io::BufReader::new(std::fs::File::open(f.path())?).lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Entry>(&line) {
                Ok(e) => out.push(e),
                Err(_) => bad += 1,
            }
        }
    }
    out.sort_by_key(|e| e.ts);
    Ok((out, bad))
}

/// Totals for a group.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Total {
    /// Known costs, USD.
    pub usd: f64,
    /// Records with unknown prices: `usd` is a lower bound when not zero.
    pub unknown: u64,
    /// Records.
    pub records: u64,
}

impl Total {
    fn add(&mut self, r: &CostRecord) {
        self.records += 1;
        match r.usd {
            Some(u) => self.usd += u,
            None => self.unknown += 1,
        }
    }
}

/// One tenant's month.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct TenantShowback {
    /// Tenant.
    pub tenant: String,
    /// Everything.
    pub total: Total,
    /// By repository (`""`: not tied to one).
    pub by_repo: BTreeMap<String, Total>,
    /// By task class.
    pub by_class: BTreeMap<String, Total>,
    /// Tasks per task class, and the mean known cost per task.
    pub per_task: BTreeMap<String, (u64, f64)>,
    /// By kind: units and cost.
    pub by_kind: BTreeMap<String, (f64, Total)>,
    /// The budget, when one is set.
    pub budget_usd: Option<f64>,
}

/// A month's showback for every tenant.
pub fn showback(entries: &[Entry], month_: &str) -> Vec<TenantShowback> {
    let mut out: BTreeMap<String, TenantShowback> = BTreeMap::new();
    let mut tasks: BTreeMap<(String, String), BTreeMap<String, f64>> = BTreeMap::new();
    for e in entries.iter().filter(|e| month(e.ts) == month_) {
        let r = &e.record;
        let a = &r.attribution;
        let t = out.entry(a.tenant.clone()).or_insert_with(|| TenantShowback {
            tenant: a.tenant.clone(),
            ..Default::default()
        });
        t.total.add(r);
        t.by_repo
            .entry(a.repo.clone().unwrap_or_default())
            .or_default()
            .add(r);
        let class = a.task_class.clone().unwrap_or_default();
        t.by_class.entry(class.clone()).or_default().add(r);
        let kind = serde_json::to_value(r.kind)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        let k = t.by_kind.entry(kind).or_default();
        k.0 += r.units;
        k.1.add(r);
        if let Some(task) = &a.task_id {
            *tasks
                .entry((a.tenant.clone(), class))
                .or_default()
                .entry(task.clone())
                .or_default() += r.usd.unwrap_or(0.0);
        }
    }
    for ((tenant, class), ts) in tasks {
        let n = ts.len() as u64;
        let mean = ts.values().sum::<f64>() / n.max(1) as f64;
        if let Some(t) = out.get_mut(&tenant) {
            t.per_task.insert(class, (n, mean));
        }
    }
    out.into_values().collect()
}

/// Budgets (`budgets.toml` or JSON).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Budgets {
    /// Shares of a budget at which to alert.
    #[serde(default = "default_alerts")]
    pub alert_at: Vec<f64>,
    /// Per tenant.
    pub tenants: BTreeMap<String, TenantBudget>,
}

fn default_alerts() -> Vec<f64> {
    vec![0.5, 0.8, 1.0]
}

/// One tenant's budgets.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TenantBudget {
    /// Per month, USD: the tenant's maximum.
    pub monthly_usd: f64,
    /// The most one request may spend.
    #[serde(default)]
    pub request_max_usd: Option<f64>,
    /// Per repository per month, each at most the tenant's.
    #[serde(default)]
    pub repos: BTreeMap<String, f64>,
}

impl Budgets {
    /// Parses and checks budgets written as JSON (the CLI also reads TOML into the same type).
    pub fn parse(text: &str) -> Result<Self, String> {
        let b: Self = serde_json::from_str(text).map_err(|e| format!("budgets: {e}"))?;
        b.validate()?;
        Ok(b)
    }

    /// Budgets within their tenant's maximum (CON-022).
    pub fn validate(&self) -> Result<(), String> {
        if self.alert_at.iter().any(|a| !(*a > 0.0 && *a <= 2.0)) {
            return Err("alert_at shares must be in (0, 2]".into());
        }
        for (name, t) in &self.tenants {
            if t.monthly_usd <= 0.0 {
                return Err(format!("tenant {name}: monthly_usd must be positive"));
            }
            for (repo, usd) in &t.repos {
                if *usd > t.monthly_usd {
                    return Err(format!(
                        "tenant {name}: the budget of {repo} ({usd}) is above the tenant's ({})",
                        t.monthly_usd
                    ));
                }
            }
            if t.request_max_usd.is_some_and(|r| r > t.monthly_usd) {
                return Err(format!(
                    "tenant {name}: request_max_usd is above the monthly budget"
                ));
            }
        }
        Ok(())
    }

    /// The budget a request may spend: what it asks for, within the tenant's maximum per request
    /// (CON-022). A tenant without a budget sets no limit.
    pub fn request_limit(&self, tenant: &str, asked: Option<f64>) -> Option<f64> {
        let max = self.tenants.get(tenant).and_then(|t| t.request_max_usd);
        match (asked, max) {
            (Some(a), Some(m)) => Some(a.min(m)),
            (a, m) => a.or(m),
        }
    }
}

/// A budget alert.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BudgetAlert {
    /// Tenant.
    pub tenant: String,
    /// Repository, for a repository budget.
    pub repo: Option<String>,
    /// Month.
    pub month: String,
    /// Spent so far (known prices).
    pub spent: f64,
    /// Budget.
    pub budget: f64,
    /// The highest alert share reached, or `None` for a projected overrun only.
    pub reached: Option<f64>,
    /// Spend at the month's end at the current pace.
    pub projected: f64,
}

fn days_in_month(m: &str) -> u64 {
    let (y, mo): (i64, u32) = (m[..4].parse().unwrap_or(1970), m[5..7].parse().unwrap_or(1));
    match mo {
        4 | 6 | 9 | 11 => 30,
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        _ => 31,
    }
}

/// Alerts for the month containing `now`: each tenant and repository budget whose spend reached an
/// alert share, or whose pace projects past the budget.
pub fn budget_alerts(entries: &[Entry], budgets: &Budgets, now: u64) -> Vec<BudgetAlert> {
    let m = month(now);
    let day: u64 = date(now)[8..10].parse().unwrap_or(1);
    let elapsed = ((day - 1) as f64 + (now % 86_400) as f64 / 86_400.0).max(1.0 / 24.0);
    let pace = days_in_month(&m) as f64 / elapsed;
    let mut spent: BTreeMap<(String, Option<String>), f64> = BTreeMap::new();
    for e in entries.iter().filter(|e| month(e.ts) == m && e.ts <= now) {
        let a = &e.record.attribution;
        let usd = e.record.usd.unwrap_or(0.0);
        *spent.entry((a.tenant.clone(), None)).or_default() += usd;
        if let Some(r) = &a.repo {
            *spent.entry((a.tenant.clone(), Some(r.clone()))).or_default() += usd;
        }
    }
    let mut out = Vec::new();
    let mut thresholds = budgets.alert_at.clone();
    thresholds.sort_by(f64::total_cmp);
    for (tenant, tb) in &budgets.tenants {
        let mut scopes: Vec<(Option<String>, f64)> = vec![(None, tb.monthly_usd)];
        scopes.extend(tb.repos.iter().map(|(r, b)| (Some(r.clone()), *b)));
        for (repo, budget) in scopes {
            let s = spent.get(&(tenant.clone(), repo.clone())).copied().unwrap_or(0.0);
            let reached = thresholds.iter().rev().find(|t| s >= *t * budget).copied();
            let projected = s * pace;
            if reached.is_some() || projected > budget {
                out.push(BudgetAlert {
                    tenant: tenant.clone(),
                    repo,
                    month: m.clone(),
                    spent: s,
                    budget,
                    reached,
                    projected,
                });
            }
        }
    }
    out
}

/// One invoice line: what a provider charged for a month, for prices whose identifiers start with
/// `prefix` (for example `anthropic/` or `aws/s3/`).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct InvoiceLine {
    /// Provider.
    pub provider: String,
    /// Price-reference prefix.
    pub prefix: String,
    /// Month, `YYYY-MM`.
    pub month: String,
    /// Charged, USD.
    pub usd: f64,
}

/// Parses `provider,prefix,month,usd` lines (a header line is skipped).
pub fn parse_invoice(csv: &str) -> Result<Vec<InvoiceLine>, String> {
    let mut out = Vec::new();
    for (i, line) in csv.lines().enumerate() {
        let f: Vec<&str> = line.split(',').map(str::trim).collect();
        if line.trim().is_empty() || (i == 0 && f.first() == Some(&"provider")) {
            continue;
        }
        let [provider, prefix, month, usd] = f.as_slice() else {
            return Err(format!("invoice line {}: want provider,prefix,month,usd", i + 1));
        };
        out.push(InvoiceLine {
            provider: provider.to_string(),
            prefix: prefix.to_string(),
            month: month.to_string(),
            usd: usd
                .parse()
                .map_err(|_| format!("invoice line {}: bad amount", i + 1))?,
        });
    }
    Ok(out)
}

/// How a line compares.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reconciled {
    /// The invoice line.
    pub line: InvoiceLine,
    /// What the ledger metered for it.
    pub metered: f64,
    /// Metered minus invoiced.
    pub difference: f64,
    /// Within tolerance.
    pub ok: bool,
    /// Records under the prefix with unknown prices (the line cannot reconcile while any remain).
    pub unknown: u64,
}

/// Compares invoice lines with the ledger. A line matches when the difference is within `relative`
/// of the invoiced amount or within `absolute` USD, and no record under it has an unknown price.
pub fn reconcile(entries: &[Entry], lines: &[InvoiceLine], relative: f64, absolute: f64) -> Vec<Reconciled> {
    lines
        .iter()
        .map(|l| {
            let mut metered = 0.0;
            let mut unknown = 0;
            for e in entries
                .iter()
                .filter(|e| month(e.ts) == l.month && e.record.price.id.starts_with(&l.prefix))
            {
                match e.record.usd {
                    Some(u) => metered += u,
                    None => unknown += 1,
                }
            }
            let difference = metered - l.usd;
            let ok =
                unknown == 0 && (difference.abs() <= absolute || difference.abs() <= relative * l.usd.abs());
            Reconciled {
                line: l.clone(),
                metered,
                difference,
                ok,
                unknown,
            }
        })
        .collect()
}

/// A showback as Markdown.
pub fn markdown(month_: &str, rows: &[TenantShowback]) -> String {
    use std::fmt::Write;
    let mut s = format!("# Showback {month_}\n\n");
    let usd = |t: &Total| {
        if t.unknown > 0 {
            format!("≥ ${:.2} ({} unpriced)", t.usd, t.unknown)
        } else {
            format!("${:.2}", t.usd)
        }
    };
    for t in rows {
        let _ = writeln!(s, "## {}\n", t.tenant);
        let _ = write!(s, "Total: {}", usd(&t.total));
        if let Some(b) = t.budget_usd {
            let _ = write!(s, " of a ${b:.2} budget ({:.0}%)", 100.0 * t.total.usd / b);
        }
        s.push_str("\n\n| Repository | Cost | Records |\n|---|---|---|\n");
        for (r, x) in &t.by_repo {
            let _ = writeln!(
                s,
                "| {} | {} | {} |",
                if r.is_empty() { "(none)" } else { r },
                usd(x),
                x.records
            );
        }
        s.push_str("\n| Task class | Cost | Tasks | Mean per task |\n|---|---|---|---|\n");
        for (c, x) in &t.by_class {
            let (n, mean) = t.per_task.get(c).copied().unwrap_or((0, 0.0));
            let _ = writeln!(
                s,
                "| {} | {} | {n} | ${mean:.4} |",
                if c.is_empty() { "(none)" } else { c },
                usd(x)
            );
        }
        s.push_str("\n| Kind | Units | Cost |\n|---|---|---|\n");
        for (k, (units, x)) in &t.by_kind {
            let _ = writeln!(s, "| {k} | {units} | {} |", usd(x));
        }
        s.push('\n');
    }
    s
}

/// (tenant, repository, task class, kind).
type CsvKey = (String, String, String, CostKind);

/// A showback as CSV: `month,tenant,repository,task_class,kind,units,usd,unpriced_records`.
pub fn csv(entries: &[Entry], month_: &str) -> String {
    let mut rows: BTreeMap<CsvKey, (f64, f64, u64)> = BTreeMap::new();
    for e in entries.iter().filter(|e| month(e.ts) == month_) {
        let a = &e.record.attribution;
        let r = rows
            .entry((
                a.tenant.clone(),
                a.repo.clone().unwrap_or_default(),
                a.task_class.clone().unwrap_or_default(),
                e.record.kind,
            ))
            .or_default();
        r.0 += e.record.units;
        match e.record.usd {
            Some(u) => r.1 += u,
            None => r.2 += 1,
        }
    }
    let mut s = String::from("month,tenant,repository,task_class,kind,units,usd,unpriced_records\n");
    for ((t, r, c, k), (units, usd, unknown)) in rows {
        let kind = serde_json::to_value(k)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        s.push_str(&format!(
            "{month_},{t},{r},{c},{kind},{units},{usd:.6},{unknown}\n"
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cost::{Attribution, PriceRef};

    fn entry(
        ts: u64,
        tenant: &str,
        repo: &str,
        class: &str,
        task: &str,
        price: PriceRef,
        units: f64,
    ) -> Entry {
        Entry {
            ts,
            record: CostRecord {
                kind: CostKind::ModelInputTokens,
                units,
                usd: price.usd_per_unit.map(|p| p * units),
                price,
                attribution: Attribution {
                    tenant: tenant.into(),
                    repo: Some(repo.into()),
                    task_class: Some(class.into()),
                    task_id: Some(task.into()),
                },
            },
        }
    }

    // 2026-11-10T00:00:00Z
    const NOV10: u64 = 1_794_268_800;

    #[test]
    fn months_and_days() {
        assert_eq!(month(NOV10), "2026-11");
        assert_eq!(days_in_month("2028-02"), 29);
        assert_eq!(days_in_month("2026-11"), 30);
    }

    #[test]
    fn budgets_stay_within_the_tenant_maximum() {
        let ok =
            r#"{"tenants": {"acme": {"monthly_usd": 100, "request_max_usd": 2, "repos": {"shop": 40}}}}"#;
        let b = Budgets::parse(ok).unwrap();
        assert_eq!(b.alert_at, [0.5, 0.8, 1.0]);
        assert_eq!(b.request_limit("acme", Some(5.0)), Some(2.0));
        assert_eq!(b.request_limit("acme", Some(1.0)), Some(1.0));
        assert_eq!(b.request_limit("acme", None), Some(2.0));
        assert_eq!(b.request_limit("other", Some(3.0)), Some(3.0));
        let over = r#"{"tenants": {"acme": {"monthly_usd": 100, "repos": {"shop": 400}}}}"#;
        assert!(Budgets::parse(over).unwrap_err().contains("above the tenant"));
    }

    #[test]
    fn alerts_at_shares_and_on_pace() {
        let p = PriceRef::known("anthropic/x/in", 1e-6);
        let b =
            Budgets::parse(r#"{"tenants": {"acme": {"monthly_usd": 100, "repos": {"shop": 20}}}}"#).unwrap();
        // 9 days in: $45 spent, $18 of it on shop.
        let es = vec![
            entry(NOV10 - 86_400 * 8, "acme", "shop", "T1", "a", p.clone(), 18e6),
            entry(NOV10 - 86_400, "acme", "web", "T2", "b", p.clone(), 27e6),
        ];
        let a = budget_alerts(&es, &b, NOV10);
        let tenant = a.iter().find(|x| x.repo.is_none()).unwrap();
        assert_eq!(tenant.reached, None, "45% is below the first share");
        assert!(
            (tenant.projected - 150.0).abs() < 1e-6,
            "on pace for $150 of $100"
        );
        let shop = a.iter().find(|x| x.repo.as_deref() == Some("shop")).unwrap();
        assert_eq!(shop.reached, Some(0.8));
        // Last month's spend does not count.
        let old = vec![entry(NOV10 - 86_400 * 20, "acme", "shop", "T1", "a", p, 99e6)];
        assert!(budget_alerts(&old, &b, NOV10).is_empty());
    }

    #[test]
    fn showback_and_reconciliation() {
        let anth = PriceRef::known("anthropic/model/in", 3e-6);
        let s3 = PriceRef::known("aws/s3/gb-month", 0.023);
        let sand = PriceRef::unknown("sandbox/cpu");
        let mut es = vec![
            entry(NOV10, "acme", "shop", "T1", "t1", anth.clone(), 1e6),
            entry(NOV10 + 5, "acme", "shop", "T1", "t2", anth.clone(), 3e6),
            entry(NOV10 + 9, "acme", "web", "T2", "t3", anth.clone(), 2e6),
            entry(NOV10 + 20, "globex", "x", "T1", "t4", sand, 60.0),
        ];
        let mut s = entry(NOV10, "acme", "", "", "", s3, 100.0);
        s.record.kind = CostKind::StorageGbMonths;
        s.record.attribution.repo = Some("shop".into());
        s.record.attribution.task_class = None;
        s.record.attribution.task_id = None;
        es.push(s);
        let rows = showback(&es, "2026-11");
        let acme = &rows[0];
        assert!((acme.total.usd - (18.0 + 2.3)).abs() < 1e-9);
        assert!((acme.by_repo["shop"].usd - (12.0 + 2.3)).abs() < 1e-9);
        assert_eq!(acme.per_task["T1"], (2, 6.0));
        assert!((acme.by_kind["storage_gb_months"].0 - 100.0).abs() < 1e-9);
        assert_eq!(rows[1].total.unknown, 1);
        let md = markdown("2026-11", &rows);
        assert!(md.contains("| T1 | $12.00 | 2 | $6.0000 |"), "{md}");
        assert!(md.contains("≥ $0.00 (1 unpriced)"));
        assert!(csv(&es, "2026-11").contains("2026-11,acme,shop,T1,model_input_tokens,4000000,12.000000,0"));
        let invoice = parse_invoice(
            "provider,prefix,month,usd\nAnthropic,anthropic/,2026-11,18.10\nAWS,aws/s3/,2026-11,2.60\nSandbox,sandbox/,2026-11,1.0\n",
        )
        .unwrap();
        let r = reconcile(&es, &invoice, 0.01, 0.05);
        assert!(r[0].ok, "18.00 against 18.10 is within 1%: {:?}", r[0]);
        assert!(!r[1].ok, "2.30 against 2.60 is not");
        assert!(!r[2].ok && r[2].unknown == 1, "unpriced records never reconcile");
    }

    #[test]
    fn the_ledger_round_trips_across_processes() {
        let dir = tempfile::tempdir().unwrap();
        let p = PriceRef::known("anthropic/x/in", 1e-6);
        let a = Ledger::new(dir.path());
        a.append(&entry(NOV10 + 2, "acme", "shop", "T1", "a", p.clone(), 5.0))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = Ledger::new(dir.path());
        b.append(&entry(NOV10 + 1, "acme", "web", "T1", "b", p, 7.0))
            .unwrap();
        std::fs::write(dir.path().join("junk.jsonl"), "not json\n").unwrap();
        let (es, bad) = read(dir.path()).unwrap();
        assert_eq!(es.len(), 2);
        assert_eq!(bad, 1);
        assert_eq!(es[0].ts, NOV10 + 1, "oldest first");
    }
}
