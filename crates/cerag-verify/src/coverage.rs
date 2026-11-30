//! Changed-line coverage (VER-060 to VER-063): the base recipe's test command, instrumented with
//! each language's standard tool, on the patched tree.
//!
//! - **Python:** the standard library's `trace` module (`python3 -m trace --count --missing
//!   --module unittest|pytest …`); `.cover` files mark executed and unexecuted lines.
//! - **JavaScript:** Node's built-in V8 coverage (`NODE_V8_COVERAGE`), block ranges mapped to lines.
//! - **Rust:** `-C instrument-coverage`, `llvm-profdata` and `llvm-cov export` (lcov), from the
//!   toolchain's `llvm-tools` component.
//!
//! A command none of these fits gets no coverage, and the gate says so and is informational
//! (VER-063).

use std::collections::BTreeMap;

/// Hit and missed executable lines per file (repository-relative paths).
pub type Lines = BTreeMap<String, (Vec<usize>, Vec<usize>)>;

const BEGIN: &str = "CERAG-COVERAGE-BEGIN";
const END: &str = "CERAG-COVERAGE-END";

const PY_POST: &str = r#"import json, os, sys
out = {}
d = '.cerag-cov'
for f in os.listdir(d) if os.path.isdir(d) else []:
    if not f.endswith('.cover'):
        continue
    mod = f[:-6]
    path = mod.replace('.', '/') + '.py'
    if not os.path.exists(path):
        alt = mod.replace('.', '/') + '/__init__.py'
        path = alt if os.path.exists(alt) else None
    if not path:
        continue
    hit, miss = [], []
    for i, line in enumerate(open(os.path.join(d, f), encoding='utf-8', errors='replace'), 1):
        head = line[:7]
        if head.startswith('>>>>>>'):
            miss.append(i)
        elif head.strip().rstrip(':').isdigit():
            hit.append(i)
    out[path] = [hit, miss]
print('CERAG-COVERAGE-BEGIN'); print(json.dumps(out)); print('CERAG-COVERAGE-END')"#;

const JS_POST: &str = r#"const fs=require('fs'),path=require('path'),url=require('url');const out={};const d='.cerag-cov';const cwd=process.cwd();
for(const f of fs.existsSync(d)?fs.readdirSync(d):[]){const j=JSON.parse(fs.readFileSync(path.join(d,f)));for(const r of j.result||[]){if(!r.url.startsWith('file://'))continue;const p=url.fileURLToPath(r.url);if(!p.startsWith(cwd+path.sep)||p.includes('node_modules'))continue;const rel=path.relative(cwd,p);const src=fs.readFileSync(p,'utf8');const ranges=[];for(const fn of r.functions)for(const g of fn.ranges)ranges.push(g);
const lines=src.split('\n');let off=0;const hit=[],miss=[];lines.forEach((l,i)=>{const t=l.trim();const start=off+l.search(/\S|$/);off+=l.length+1;if(!t||t.startsWith('//'))return;let best=null;for(const g of ranges)if(g.startOffset<=start&&start<g.endOffset&&(!best||g.endOffset-g.startOffset<best.endOffset-best.startOffset))best=g;if(!best)return;(best.count>0?hit:miss).push(i+1);});
const prev=out[rel];if(prev){out[rel]=[[...new Set([...prev[0],...hit])],prev[1].filter(x=>!hit.includes(x))];}else out[rel]=[hit,miss];}}
console.log('CERAG-COVERAGE-BEGIN');console.log(JSON.stringify(out));console.log('CERAG-COVERAGE-END');"#;

/// The instrumented command for a recipe's test command, or `None` when no tool fits.
pub fn command(test: &str) -> Option<String> {
    instrument(test, "")
}

/// Instruments one explicitly selected test. A failing runner ends the command before report collection.
pub fn sample_command(test: &str) -> Option<String> {
    instrument(test, " || exit $?")
}

fn instrument(test: &str, guard: &str) -> Option<String> {
    let py_post = format!("python3 -c {}", shell_quote(PY_POST));
    for (runner, module) in [
        ("python3 -m unittest", "unittest"),
        ("python -m unittest", "unittest"),
        ("python3 -m pytest", "pytest"),
        ("python -m pytest", "pytest"),
    ] {
        if let Some(i) = test.find(runner) {
            let rest = &test[i + runner.len()..];
            let py = &test[..i + runner.find(" -m").unwrap_or(0)];
            return Some(format!(
                "rm -rf .cerag-cov; {py}{} -m trace --count --missing --coverdir .cerag-cov --ignore-dir \"$({py} -c 'import sys;print(sys.base_prefix)')\" --module {module}{rest}{guard}; {py_post}",
                if py.is_empty() { "python3" } else { "" }
            ));
        }
    }
    if test.contains("node --test") || test.contains("npm test") || test.contains("npm run test") {
        return Some(format!(
            "rm -rf .cerag-cov; NODE_V8_COVERAGE=.cerag-cov {test}{guard}; node -e {}",
            shell_quote(JS_POST)
        ));
    }
    if test.contains("cargo test") {
        let base = test.split(" -- ").next().unwrap_or(test).to_string();
        return Some(format!(
            "rm -rf .cerag-cov; mkdir -p .cerag-cov; export RUSTFLAGS='-C instrument-coverage' LLVM_PROFILE_FILE=\"$PWD/.cerag-cov/%p-%m.profraw\" CARGO_TARGET_DIR=target/cerag-cov; {test}{guard}; \
T=$(dirname \"$(rustc --print target-libdir)\")/bin; \"$T/llvm-profdata\" merge -sparse .cerag-cov/*.profraw -o .cerag-cov/all.profdata && \
OBJS=$({base} --no-run --message-format=json 2>/dev/null | python3 -c 'import sys,json\nfor l in sys.stdin:\n  try: j=json.loads(l)\n  except Exception: continue\n  e=j.get(\"executable\")\n  if e: print(\"-object\", e)'); \
echo {BEGIN}; \"$T/llvm-cov\" export -format=lcov -instr-profile=.cerag-cov/all.profdata $OBJS 2>/dev/null; echo {END}"
        ));
    }
    None
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Reads the post-processor's output (JSON for Python and JavaScript, lcov for Rust).
pub fn parse(output: &str, root_hint: Option<&str>) -> Lines {
    let Some(start) = output.find(BEGIN) else {
        return Lines::new();
    };
    let body = &output[start + BEGIN.len()..];
    let body = &body[..body.find(END).unwrap_or(body.len())];
    let t = body.trim();
    if t.starts_with('{') {
        let v: serde_json::Value = serde_json::from_str(t).unwrap_or_default();
        return v
            .as_object()
            .map(|o| {
                o.iter()
                    .map(|(k, x)| {
                        let nums = |i: usize| {
                            x[i].as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|n| n.as_u64().map(|n| n as usize))
                                .collect::<Vec<_>>()
                        };
                        (k.clone(), (nums(0), nums(1)))
                    })
                    .collect()
            })
            .unwrap_or_default();
    }
    // lcov: SF:<absolute path>, DA:<line>,<count>.
    let mut out = Lines::new();
    let mut cur: Option<String> = None;
    for l in t.lines() {
        if let Some(p) = l.strip_prefix("SF:") {
            let rel = root_hint
                .and_then(|r| p.split_once(&format!("{r}/")).map(|(_, x)| x.to_string()))
                .or_else(|| p.split_once("/src/").map(|(_, x)| format!("src/{x}")));
            cur = rel;
        } else if let (Some(c), Some(da)) = (cur.as_ref(), l.strip_prefix("DA:")) {
            let mut it = da.split(',');
            if let (Some(ln), Some(n)) = (
                it.next().and_then(|x| x.parse::<usize>().ok()),
                it.next().and_then(|x| x.parse::<u64>().ok()),
            ) {
                let e = out.entry(c.clone()).or_default();
                if n > 0 {
                    if !e.0.contains(&ln) {
                        e.0.push(ln);
                    }
                    e.1.retain(|x| *x != ln);
                } else if !e.0.contains(&ln) && !e.1.contains(&ln) {
                    e.1.push(ln);
                }
            }
        } else if l == "end_of_record" {
            cur = None;
        }
    }
    out
}

/// Changed-line coverage: (covered, executable, uncovered `path:line` citations).
pub fn changed(lines: &Lines, changed: &[(String, Vec<usize>)]) -> (usize, usize, Vec<String>) {
    let (mut covered, mut exec, mut missing) = (0, 0, Vec::new());
    for (path, ls) in changed {
        let Some((hit, miss)) = lines.get(path) else {
            continue;
        };
        for l in ls {
            if hit.contains(l) {
                covered += 1;
                exec += 1;
            } else if miss.contains(l) {
                exec += 1;
                missing.push(format!("{path}:{l}"));
            }
        }
    }
    (covered, exec, missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_instrumented_per_language() {
        assert!(
            command("python3 -m unittest discover -v -s tests -t .")
                .unwrap()
                .contains("-m trace --count --missing --coverdir .cerag-cov")
        );
        assert!(
            command("python3 -m unittest discover -v -s tests -t .")
                .unwrap()
                .contains("--module unittest discover -v -s tests -t .")
        );
        assert!(
            command("node --test --test-reporter=tap")
                .unwrap()
                .starts_with("rm -rf .cerag-cov; NODE_V8_COVERAGE=.cerag-cov node --test")
        );
        assert!(
            command("cargo test --offline -- --test-threads=1")
                .unwrap()
                .contains("instrument-coverage")
        );
        assert!(command("make check").is_none());
    }

    #[test]
    fn outputs_are_parsed_and_changed_lines_scored() {
        let json = format!("noise\n{BEGIN}\n{{\"mathx.py\": [[4, 5, 12], [7, 8]]}}\n{END}\n");
        let l = parse(&json, None);
        let (c, e, miss) = changed(&l, &[("mathx.py".into(), vec![4, 7, 9])]);
        assert_eq!((c, e, miss), (1, 2, vec!["mathx.py:7".to_string()]));
        let lcov = format!("{BEGIN}\nSF:/tmp/x/03-patched/src/lib.rs\nDA:2,5\nDA:6,0\nend_of_record\n{END}");
        let l = parse(&lcov, None);
        assert_eq!(l["src/lib.rs"], (vec![2], vec![6]));
    }
}
