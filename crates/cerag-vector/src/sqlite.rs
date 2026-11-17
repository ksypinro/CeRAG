//! The sqlite-vec extension: one `vec0` virtual table with the namespace as a partition key, so a
//! search reads only the selected namespaces' partitions.

use crate::{Neighbour, Result, VectorError, VectorStore, merge};
use rusqlite::{Connection, params};
use std::sync::{Mutex, Once};

fn err(e: impl std::fmt::Display) -> VectorError {
    VectorError(format!("sqlite-vec: {e}"))
}

/// Registers sqlite-vec with every SQLite connection this process opens afterwards.
pub fn register() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: `sqlite3_vec_init` is the extension's entry point, with the signature SQLite expects
        // of an automatic extension (`int(sqlite3*, char**, const sqlite3_api_routines*)`); the crate
        // declares it without arguments, so the pointer is cast to the type `sqlite3_auto_extension`
        // takes. It is registered once, before any connection of this store is opened, and SQLite calls
        // it for each new connection. This is the registration the sqlite-vec crate documents.
        #[allow(unsafe_code)]
        unsafe {
            rusqlite::ffi::sqlite3_auto_extension(Some(std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(
                    *mut rusqlite::ffi::sqlite3,
                    *mut *mut std::os::raw::c_char,
                    *const rusqlite::ffi::sqlite3_api_routines,
                ) -> std::os::raw::c_int,
            >(
                sqlite_vec::sqlite3_vec_init as *const ()
            )));
        }
    });
}

/// The sqlite-vec store.
#[derive(Debug)]
pub struct SqliteVec {
    conn: Mutex<Connection>,
    dims: usize,
}

fn blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

impl SqliteVec {
    /// An in-memory store of `dims`-dimensional vectors (a path gives a file).
    pub fn open(path: Option<&std::path::Path>, dims: usize) -> Result<Self> {
        register();
        let conn = match path {
            Some(p) => Connection::open(p),
            None => Connection::open_in_memory(),
        }
        .map_err(err)?;
        conn.execute_batch(&format!(
            "CREATE VIRTUAL TABLE IF NOT EXISTS vec USING vec0(
                 namespace text partition key,
                 embedding float[{dims}] distance_metric=cosine
             );
             CREATE TABLE IF NOT EXISTS item (
                 rowid INTEGER PRIMARY KEY, namespace TEXT NOT NULL, id TEXT NOT NULL, UNIQUE (namespace, id)
             );"
        ))
        .map_err(err)?;
        Ok(Self {
            conn: Mutex::new(conn),
            dims,
        })
    }

    /// The extension's version.
    pub fn version(&self) -> Result<String> {
        self.conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .query_row("SELECT vec_version()", [], |r| r.get(0))
            .map_err(err)
    }
}

impl VectorStore for SqliteVec {
    fn name(&self) -> &'static str {
        "sqlite-vec"
    }

    fn add(&self, namespace: &str, items: &[(String, Vec<f32>)]) -> Result<()> {
        let mut c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = c.transaction().map_err(err)?;
        for (id, v) in items {
            if v.len() != self.dims {
                return Err(VectorError(format!(
                    "{} dimensions, expected {}",
                    v.len(),
                    self.dims
                )));
            }
            let old: Option<i64> = tx
                .query_row(
                    "SELECT rowid FROM item WHERE namespace = ?1 AND id = ?2",
                    params![namespace, id],
                    |r| r.get(0),
                )
                .ok();
            if let Some(r) = old {
                tx.execute("DELETE FROM vec WHERE rowid = ?1", [r]).map_err(err)?;
                tx.execute("DELETE FROM item WHERE rowid = ?1", [r])
                    .map_err(err)?;
            }
            tx.execute(
                "INSERT INTO item (namespace, id) VALUES (?1, ?2)",
                params![namespace, id],
            )
            .map_err(err)?;
            let rowid = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO vec (rowid, namespace, embedding) VALUES (?1, ?2, ?3)",
                params![rowid, namespace, blob(v)],
            )
            .map_err(err)?;
        }
        tx.commit().map_err(err)
    }

    fn drop_namespace(&self, namespace: &str) -> Result<()> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        c.execute(
            "DELETE FROM vec WHERE rowid IN (SELECT rowid FROM item WHERE namespace = ?1)",
            [namespace],
        )
        .map_err(err)?;
        c.execute("DELETE FROM item WHERE namespace = ?1", [namespace])
            .map_err(err)?;
        Ok(())
    }

    fn search(&self, namespaces: &[String], query: &[f32], k: usize) -> Result<Vec<Neighbour>> {
        let c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = c
            .prepare_cached(
                "SELECT item.id, vec.distance FROM vec JOIN item ON item.rowid = vec.rowid
                 WHERE vec.embedding MATCH ?1 AND vec.k = ?2 AND vec.namespace = ?3",
            )
            .map_err(err)?;
        let q = blob(query);
        let mut all = Vec::new();
        for ns in namespaces {
            let rows = stmt
                .query_map(params![q, k as i64, ns], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
                })
                .map_err(err)?;
            for row in rows {
                let (id, d) = row.map_err(err)?;
                all.push(Neighbour {
                    namespace: ns.clone(),
                    id,
                    score: 1.0 - d as f32,
                });
            }
        }
        Ok(merge(all, k))
    }

    fn len(&self) -> usize {
        self.conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .query_row("SELECT count(*) FROM item", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0) as usize
    }
}
