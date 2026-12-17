//! Postgres transactions for tenant queues. Managed run journals stay on the executor volume.

use super::{Queue, Result};
use crate::pg;
use postgres::Client;

/// Postgres connection settings for the durable queue.
pub struct Store(String);

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Store {
    /// Connect and initialize tables under a migration lock.
    pub fn connect(url: String) -> Result<Self> {
        let mut client = pg::client(&url).map_err(error)?;
        let mut tx = client.transaction().map_err(error)?;
        tx.query_one("SELECT pg_advisory_xact_lock(52005200::bigint)", &[])
            .map_err(error)?;
        tx.batch_execute(
            "CREATE TABLE IF NOT EXISTS public.cerag_background_v1 (
            tenant text PRIMARY KEY, queue text NOT NULL
        )",
        )
        .map_err(error)?;
        tx.commit().map_err(error)?;
        Ok(Self(url))
    }

    /// Hold this connection for the life of the executor. A second executor may not reclaim leases
    /// while this one owns the database lock.
    pub fn executor(&self) -> Result<Client> {
        let mut client = pg::client(&self.0).map_err(error)?;
        let acquired: bool = client
            .query_one("SELECT pg_try_advisory_lock(52005201::bigint)", &[])
            .map_err(error)?
            .get(0);
        if !acquired {
            return Err("a background executor is already active".into());
        }
        Ok(client)
    }

    /// Serialize an intake, lifecycle change, or lease reservation for one tenant.
    pub fn write<T>(&self, tenant: &str, change: impl FnOnce(&mut Queue) -> Result<T>) -> Result<T> {
        let mut client = pg::client(&self.0).map_err(error)?;
        let mut tx = client.transaction().map_err(error)?;
        tx.execute(
            "INSERT INTO public.cerag_background_v1 VALUES ($1, $2)
            ON CONFLICT (tenant) DO NOTHING",
            &[&tenant, &"{}"],
        )
        .map_err(error)?;
        let row = tx
            .query_one(
                "SELECT queue FROM public.cerag_background_v1 WHERE tenant = $1 FOR UPDATE",
                &[&tenant],
            )
            .map_err(error)?;
        let value: String = row.get(0);
        let mut queue: Queue = if value == "{}" {
            Queue::default()
        } else {
            serde_json::from_str(&value).map_err(error)?
        };
        let result = change(&mut queue)?;
        tx.execute(
            "UPDATE public.cerag_background_v1 SET queue = $2 WHERE tenant = $1",
            &[&tenant, &serde_json::to_string(&queue).map_err(error)?],
        )
        .map_err(error)?;
        tx.commit().map_err(error)?;
        Ok(result)
    }

    /// Read a committed tenant queue without taking a write lock.
    pub fn read(&self, tenant: &str) -> Result<Queue> {
        let mut client = pg::client(&self.0).map_err(error)?;
        client
            .query_opt(
                "SELECT queue FROM public.cerag_background_v1 WHERE tenant = $1",
                &[&tenant],
            )
            .map_err(error)?
            .map_or_else(
                || Ok(Queue::default()),
                |row| {
                    let data: String = row.get(0);
                    serde_json::from_str(&data).map_err(error)
                },
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::background::{Job, Target, identifier};

    #[test]
    fn postgres_intake_and_concurrent_redelivery() {
        let Ok(url) = std::env::var("CERAG_TEST_POSTGRES") else {
            eprintln!("skipped: set CERAG_TEST_POSTGRES to exercise BP-52 storage");
            return;
        };
        let store = Store::connect(url.clone()).unwrap();
        let tenant = format!("bp52-test-{}", identifier().unwrap());
        let ids = std::thread::scope(|scope| {
            (0..8)
                .map(|index| {
                    let tenant = &tenant;
                    let store = &store;
                    scope.spawn(move || {
                        let job = Job::new(
                            format!("job-{index}"),
                            "owner".into(),
                            Target {
                                repository: "acme/repo".into(),
                                base: "base".into(),
                                team: "docs".into(),
                            },
                            "Update README".into(),
                            "docs".into(),
                            1,
                        );
                        store
                            .write(tenant, |queue| Ok(queue.enqueue("slack:team:event".into(), job)))
                            .unwrap()
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|task| task.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert!(ids.iter().all(|id| *id == ids[0]));
        assert_eq!(store.read(&tenant).unwrap().jobs.len(), 1);
        pg::client(&url)
            .unwrap()
            .execute(
                "DELETE FROM public.cerag_background_v1 WHERE tenant = $1",
                &[&tenant],
            )
            .unwrap();
    }
}
