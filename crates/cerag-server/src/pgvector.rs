//! pgvector, the server vector backend candidate (BP-30): vectors in the tenant's Postgres, beside the
//! catalogue, under its encryption, backups and retention (SEC-068). One table per dimension count with
//! an HNSW index on cosine distance; the namespace is a column, and a search selects namespaces in its
//! `WHERE` clause with pgvector's iterative index scan, so a filter does not cut recall.

use crate::pg::client;
use cerag_vector::{Neighbour, Result, VectorError, VectorStore, merge};
use std::sync::Mutex;

fn err(e: impl std::fmt::Display) -> VectorError {
    VectorError(format!("pgvector: {e}"))
}

fn literal(v: &[f32]) -> String {
    let parts: Vec<String> = v.iter().map(|x| format!("{x}")).collect();
    format!("[{}]", parts.join(","))
}

/// The pgvector store.
pub struct PgVector {
    conn: Mutex<postgres::Client>,
    dims: usize,
    table: String,
}

impl std::fmt::Debug for PgVector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgVector").field("table", &self.table).finish()
    }
}

impl PgVector {
    /// Connects (same TLS rules as the catalogue), creates the extension, the table and the index.
    /// `table_prefix` keeps test runs apart.
    pub fn connect(url: &str, dims: usize, table_prefix: &str) -> Result<Self> {
        let mut c = client(url).map_err(err)?;
        if !table_prefix
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(VectorError("invalid table prefix".into()));
        }
        let table = format!("{table_prefix}vectors_{dims}");
        c.batch_execute(&format!(
            "CREATE EXTENSION IF NOT EXISTS vector;
             CREATE TABLE IF NOT EXISTS {table} (
                 namespace TEXT NOT NULL, id TEXT NOT NULL, embedding vector({dims}) NOT NULL,
                 PRIMARY KEY (namespace, id));
             CREATE INDEX IF NOT EXISTS {table}_hnsw ON {table} USING hnsw (embedding vector_cosine_ops);"
        ))
        .map_err(err)?;
        // Filtered searches keep scanning the index until enough rows pass the filter.
        let _ = c.batch_execute("SET hnsw.iterative_scan = relaxed_order; SET hnsw.ef_search = 64;");
        Ok(Self {
            conn: Mutex::new(c),
            dims,
            table,
        })
    }

    /// The extension's version.
    pub fn version(&self) -> Result<String> {
        let mut c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let row = c
            .query_one(
                "SELECT extversion FROM pg_extension WHERE extname = 'vector'",
                &[],
            )
            .map_err(err)?;
        Ok(row.get(0))
    }

    /// Drops the table (tests).
    pub fn destroy(&self) -> Result<()> {
        let mut c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        c.batch_execute(&format!("DROP TABLE IF EXISTS {}", self.table))
            .map_err(err)
    }
}

impl VectorStore for PgVector {
    fn name(&self) -> &'static str {
        "pgvector-hnsw"
    }

    fn add(&self, namespace: &str, items: &[(String, Vec<f32>)]) -> Result<()> {
        let mut c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut tx = c.transaction().map_err(err)?;
        let stmt = tx
            .prepare(&format!(
                "INSERT INTO {} (namespace, id, embedding) VALUES ($1, $2, $3::text::vector)
                 ON CONFLICT (namespace, id) DO UPDATE SET embedding = EXCLUDED.embedding",
                self.table
            ))
            .map_err(err)?;
        for (id, v) in items {
            if v.len() != self.dims {
                return Err(VectorError(format!(
                    "{} dimensions, expected {}",
                    v.len(),
                    self.dims
                )));
            }
            tx.execute(&stmt, &[&namespace, id, &literal(v)]).map_err(err)?;
        }
        tx.commit().map_err(err)
    }

    fn drop_namespace(&self, namespace: &str) -> Result<()> {
        let mut c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        c.execute(
            &format!("DELETE FROM {} WHERE namespace = $1", self.table),
            &[&namespace],
        )
        .map_err(err)?;
        Ok(())
    }

    fn search(&self, namespaces: &[String], query: &[f32], k: usize) -> Result<Vec<Neighbour>> {
        let mut c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let rows = c
            .query(
                &format!(
                    "SELECT namespace, id, (1 - (embedding <=> $1::text::vector))::real FROM {}
                     WHERE namespace = ANY($2) ORDER BY embedding <=> $1::text::vector LIMIT $3",
                    self.table
                ),
                &[&literal(query), &namespaces, &(k as i64)],
            )
            .map_err(err)?;
        Ok(merge(
            rows.iter()
                .map(|r| Neighbour {
                    namespace: r.get(0),
                    id: r.get(1),
                    score: r.get(2),
                })
                .collect(),
            k,
        ))
    }

    fn len(&self) -> usize {
        let mut c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        c.query_one(&format!("SELECT count(*) FROM {}", self.table), &[])
            .map(|r| r.get::<_, i64>(0) as usize)
            .unwrap_or(0)
    }
}
