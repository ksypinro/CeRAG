//! Live package registries and OSV for the dependency gate (BP-39): pypi.org, registry.npmjs.org,
//! crates.io, proxy.golang.org and api.osv.dev. Only package names and versions are sent. Answers
//! are cached for a day under `$CERAG_HOME/verify/registry-cache/`.

use cerag_verify::deps::{Eco, PackageInfo, Registry, Vuln};
use cerag_verify::security::Severity;
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

/// The live registries.
pub struct Live {
    http: reqwest::blocking::Client,
    cache: PathBuf,
}

/// Seconds since the Unix epoch of an ISO 8601 time (`2024-05-01T12:30:00Z`, fractions ignored).
pub fn epoch(iso: &str) -> Option<u64> {
    let (date, time) = iso.split_once('T').unwrap_or((iso, "00:00:00"));
    let mut d = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time
        .trim_end_matches('Z')
        .split([':', '.', '+'])
        .map(|x| x.parse::<i64>().ok());
    let (h, mi, s) = (
        t.next().flatten().unwrap_or(0),
        t.next().flatten().unwrap_or(0),
        t.next().flatten().unwrap_or(0),
    );
    let (y2, m2) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * m2 + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + mi * 60 + s).ok()
}

fn spdx_from_classifiers(info: &Value) -> Option<String> {
    let map = [
        ("MIT License", "MIT"),
        ("Apache Software License", "Apache-2.0"),
        ("BSD License", "BSD-3-Clause"),
        ("ISC License", "ISC"),
        ("Mozilla Public License 2.0", "MPL-2.0"),
        ("GNU Affero General Public License v3", "AGPL-3.0-only"),
        ("GNU General Public License v3", "GPL-3.0-only"),
        ("GNU General Public License v2", "GPL-2.0-only"),
        ("GNU Lesser General Public License v3", "LGPL-3.0-only"),
        ("Python Software Foundation License", "PSF-2.0"),
    ];
    let cls = info["classifiers"].as_array()?;
    cls.iter().filter_map(|c| c.as_str()).find_map(|c| {
        map.iter()
            .find(|(k, _)| c.contains(k))
            .map(|(_, v)| v.to_string())
    })
}

fn repo_like(u: &str) -> bool {
    [
        "github.com/",
        "gitlab.com/",
        "bitbucket.org/",
        "codeberg.org/",
        "sr.ht/",
        "git.",
    ]
    .iter()
    .any(|h| u.contains(h))
}

impl Live {
    /// A client with the platform's trust roots.
    pub fn new() -> Result<Live, String> {
        let tls = cerag_connectors::tls::client_config(None).map_err(|e| e.to_string())?;
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent("cerag-verify")
            .redirect(reqwest::redirect::Policy::none())
            .tls_backend_preconfigured(tls)
            .build()
            .map_err(|e| e.to_string())?;
        let cache = cerag_daemon::paths::home().join("verify").join("registry-cache");
        std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
        Ok(Live { http, cache })
    }

    /// GET JSON (cached a day); `None` for a 404.
    fn get(&self, url: &str, body: Option<&Value>) -> Result<Option<Value>, String> {
        let key =
            blake3::hash(format!("{url}|{}", body.map(|b| b.to_string()).unwrap_or_default()).as_bytes())
                .to_hex()
                .to_string();
        let file = self.cache.join(format!("{key}.json"));
        if let Ok(m) = std::fs::metadata(&file)
            && m.modified()
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age < Duration::from_secs(86_400))
            && let Ok(t) = std::fs::read_to_string(&file)
        {
            return Ok(serde_json::from_str::<Value>(&t).ok().filter(|v| !v.is_null()));
        }
        let req = match body {
            Some(b) => self.http.post(url).json(b),
            None => self.http.get(url),
        };
        let resp = req.send().map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let v = match status {
            404 => Value::Null,
            200..=299 => resp.json::<Value>().map_err(|e| e.to_string())?,
            s => return Err(format!("{url}: HTTP {s}")),
        };
        let _ = std::fs::write(&file, v.to_string());
        Ok((!v.is_null()).then_some(v))
    }
}

fn package_url(host: &'static str, parts: &[&str]) -> Result<reqwest::Url, String> {
    use cerag_core::trust::Labeled;
    use cerag_policy::flow::{self, Field};

    let address = Labeled::system(host.to_owned());
    let address = flow::trusted(&address, Field::RegistryAddress)?;
    let mut url = reqwest::Url::parse(address).map_err(|_| "invalid compiled registry address")?;
    if parts.iter().any(|part| matches!(*part, "" | "." | "..")) {
        return Err("invalid registry package path".into());
    }
    url.path_segments_mut()
        .map_err(|_| "invalid compiled registry path")?
        .pop_if_empty()
        .extend(parts);
    Ok(url)
}

impl Registry for Live {
    fn package(&self, eco: Eco, name: &str, version: Option<&str>) -> Result<PackageInfo, String> {
        let mut p = PackageInfo::default();
        match eco {
            Eco::PyPI => {
                let url = package_url("https://pypi.org", &["pypi", name, "json"])?;
                let Some(v) = self.get(url.as_str(), None)? else {
                    return Ok(p);
                };
                p.exists = true;
                let info = &v["info"];
                let ver = version
                    .map(str::to_string)
                    .or(info["version"].as_str().map(str::to_string));
                let files = ver
                    .as_deref()
                    .and_then(|x| v["releases"][x].as_array())
                    .cloned()
                    .unwrap_or_default();
                p.published = files
                    .iter()
                    .filter_map(|f| f["upload_time_iso_8601"].as_str().and_then(epoch))
                    .min();
                p.install_scripts = (!files.is_empty()).then(|| {
                    !files
                        .iter()
                        .any(|f| f["packagetype"].as_str() == Some("bdist_wheel"))
                });
                p.version = ver;
                p.versions = v["releases"].as_object().map(|o| o.len());
                p.licence = info["license_expression"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| spdx_from_classifiers(info))
                    .or_else(|| {
                        info["license"]
                            .as_str()
                            .filter(|s| !s.is_empty() && s.len() < 40)
                            .map(str::to_string)
                    });
                let mut urls: Vec<String> = info["project_urls"]
                    .as_object()
                    .map(|o| {
                        o.values()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                urls.extend(info["home_page"].as_str().map(str::to_string));
                p.repository = urls.into_iter().find(|u| repo_like(u));
            }
            Eco::Npm => {
                let url = package_url("https://registry.npmjs.org", &[name])?;
                let Some(v) = self.get(url.as_str(), None)? else {
                    return Ok(p);
                };
                p.exists = true;
                let ver = version
                    .map(str::to_string)
                    .or(v["dist-tags"]["latest"].as_str().map(str::to_string));
                if let Some(x) = ver.as_deref() {
                    let meta = &v["versions"][x];
                    p.published = v["time"][x].as_str().and_then(epoch);
                    p.install_scripts = Some(
                        ["preinstall", "install", "postinstall"]
                            .iter()
                            .any(|k| meta["scripts"][*k].is_string()),
                    );
                    p.provenance = Some(meta["dist"]["attestations"].is_object());
                    p.licence = meta["license"].as_str().map(str::to_string);
                }
                p.version = ver;
                p.versions = v["versions"].as_object().map(|o| o.len());
                p.maintainers = v["maintainers"].as_array().map(|a| a.len());
                p.repository = v["repository"]["url"]
                    .as_str()
                    .or(v["repository"].as_str())
                    .map(str::to_string);
            }
            Eco::Crates => {
                let url = package_url("https://crates.io", &["api", "v1", "crates", name])?;
                let Some(v) = self.get(url.as_str(), None)? else {
                    return Ok(p);
                };
                p.exists = true;
                let ver = version
                    .map(|x| x.trim_start_matches(['^', '~', '=']).to_string())
                    .or(v["crate"]["max_stable_version"].as_str().map(str::to_string));
                let vs = v["versions"].as_array().cloned().unwrap_or_default();
                if let Some(x) = vs.iter().find(|e| ver.as_deref() == e["num"].as_str()) {
                    p.published = x["created_at"].as_str().and_then(epoch);
                    p.licence = x["license"].as_str().map(str::to_string);
                }
                p.version = ver;
                p.versions = Some(vs.len());
                p.downloads = v["crate"]["downloads"].as_u64();
                p.repository = v["crate"]["repository"].as_str().map(str::to_string);
            }
            Eco::Go => {
                let v = version.unwrap_or("latest");
                let version_file = format!("{v}.info");
                let mut parts: Vec<_> = name.split('/').collect();
                if v == "latest" {
                    parts.push("@latest");
                } else {
                    parts.extend(["@v", &version_file]);
                }
                let url = package_url("https://proxy.golang.org", &parts)?;
                let Some(info) = self.get(url.as_str(), None)? else {
                    return Ok(p);
                };
                p.exists = true;
                p.published = info["Time"].as_str().and_then(epoch);
                p.version = info["Version"].as_str().map(str::to_string);
                p.repository = repo_like(name).then(|| format!("https://{name}"));
            }
        }
        Ok(p)
    }

    fn vulns(&self, eco: Eco, name: &str, version: &str) -> Result<Vec<Vuln>, String> {
        let body =
            serde_json::json!({ "package": { "name": name, "ecosystem": eco.osv() }, "version": version });
        let Some(v) = self.get("https://api.osv.dev/v1/query", Some(&body))? else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for x in v["vulns"].as_array().into_iter().flatten() {
            let sev = x["database_specific"]["severity"]
                .as_str()
                .map(|s| {
                    if s.eq_ignore_ascii_case("MODERATE") {
                        "MEDIUM"
                    } else {
                        s
                    }
                })
                .map(Severity::parse)
                .unwrap_or(Severity::Medium);
            let fixed = x["affected"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|a| a["ranges"].as_array().cloned().unwrap_or_default())
                .flat_map(|r| r["events"].as_array().cloned().unwrap_or_default())
                .find_map(|e| e["fixed"].as_str().map(str::to_string));
            out.push(Vuln {
                id: x["id"].as_str().unwrap_or("").into(),
                severity: sev,
                fixed,
                summary: x["summary"].as_str().unwrap_or("").chars().take(120).collect(),
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn iso_times_become_epochs() {
        assert_eq!(super::epoch("1970-01-02T00:00:00Z"), Some(86_400));
        assert_eq!(super::epoch("2024-02-29T12:00:00.123456Z"), Some(1_709_208_000));
    }
}

#[cfg(test)]
mod registry_address_tests {
    #[test]
    fn package_text_cannot_select_a_registry_or_insert_url_delimiters() {
        let url = super::package_url(
            "https://registry.npmjs.org",
            &["@review/example?redirect=https://evil.example#ignore"],
        )
        .unwrap();
        assert_eq!(url.host_str(), Some("registry.npmjs.org"));
        assert!(url.query().is_none() && url.fragment().is_none());
        assert!(url.path().contains("%2F"));
        assert!(super::package_url("https://proxy.golang.org", &["..", "repo"]).is_err());
    }
}
