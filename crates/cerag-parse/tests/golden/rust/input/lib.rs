//! Storage engine.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use crate::codec::Codec as C;
use super::prelude::*;
extern crate alloc;

/// Maximum key size.
pub const MAX_KEY: usize = 1024;

/// A key-value store.
#[derive(Debug, Default)]
pub struct Store {
    data: HashMap<String, Vec<u8>>,
    pub(crate) hits: u64,
}

/// Errors.
pub enum Error {
    /// Not found.
    Missing(String),
    Io(io::Error),
}

pub trait Backend {
    fn get(&self, key: &str) -> Option<Vec<u8>>;
}

impl Store {
    /// Creates a store.
    pub fn new() -> Self {
        Self::default()
    }

    fn lookup(&mut self, key: &str) -> Option<&Vec<u8>> {
        let found = self.data.get(key);
        self.hits += 1;
        found
    }
}

impl Backend for Store {
    fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.data.get(key).cloned()
    }
}

macro_rules! check {
    ($e:expr) => { assert!($e) };
}

mod tests {
    #[test]
    fn works() {
        let s = super::Store::new();
        check!(s.hits == 0);
    }
}

type Map = HashMap<String, String>;
