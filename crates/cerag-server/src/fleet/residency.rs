//! Residency (BP-26, SEC-062): a tenant's storage and processing stay in its configured region, and each
//! provider's processing region is recorded.
//!
//! A deployment serves one region. `[residency]` names it; the configuration is refused at start-up
//! when the tenant, object storage, the catalogue, a query node or a provider is declared elsewhere.
//! The check is on declarations: the operator states where each service runs, and the deployment
//! tooling (Helm values per region) keeps them true.

use serde::{Deserialize, Serialize};

/// `[residency]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResidencyConfig {
    /// The deployment's region.
    pub region: String,
    /// Where the catalogue (Postgres) runs.
    pub catalog_region: String,
    /// Where each provider processes data (models, embeddings), recorded for the register.
    #[serde(default)]
    pub providers: Vec<ProviderRegion>,
}

/// A provider and its processing region.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderRegion {
    /// Provider name, as in `docs/providers.md`.
    pub name: String,
    /// Its processing region.
    pub region: String,
}

/// A declared location to check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Placement {
    /// What (`tenant acme`, `object storage`, `node q-3`, `provider X`).
    pub what: String,
    /// Its region.
    pub region: String,
}

/// Checks every placement against the deployment's region; the first violation is an error. Returns
/// the record of placements (logged at start-up, SEC-062).
pub fn check(cfg: &ResidencyConfig, placements: &[Placement]) -> Result<Vec<Placement>, String> {
    let mut all = placements.to_vec();
    all.push(Placement {
        what: "catalogue".into(),
        region: cfg.catalog_region.clone(),
    });
    all.extend(cfg.providers.iter().map(|p| Placement {
        what: format!("provider {}", p.name),
        region: p.region.clone(),
    }));
    for p in &all {
        if !p.region.eq_ignore_ascii_case(&cfg.region) {
            return Err(format!(
                "residency: {} is in region {} but this deployment serves {} (SEC-062)",
                p.what, p.region, cfg.region
            ));
        }
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_must_be_in_the_region() {
        let cfg = ResidencyConfig {
            region: "eu-west-1".into(),
            catalog_region: "eu-west-1".into(),
            providers: vec![ProviderRegion {
                name: "self-hosted".into(),
                region: "EU-WEST-1".into(),
            }],
        };
        let ok = [Placement {
            what: "tenant acme".into(),
            region: "eu-west-1".into(),
        }];
        assert_eq!(check(&cfg, &ok).unwrap().len(), 3);
        let bad = [Placement {
            what: "object storage".into(),
            region: "us-east-1".into(),
        }];
        let e = check(&cfg, &bad).unwrap_err();
        assert!(e.contains("object storage is in region us-east-1"), "{e}");
        let mut p = cfg.clone();
        p.providers[0].region = "us-west-2".into();
        assert!(check(&p, &ok).unwrap_err().contains("provider self-hosted"));
    }
}
