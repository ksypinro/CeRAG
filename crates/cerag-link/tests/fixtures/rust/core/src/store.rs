pub mod disk;

use crate::model::User;
use std::collections::HashMap;

pub struct Store {
    users: HashMap<String, User>,  // @link core/src/model.rs#User
}

impl Store {
    pub fn add(&mut self, name: &str) -> &User {
        let u = User::new(name);  // @link core/src/model.rs#User, core/src/model.rs#User::new
        disk::persist(&u);  // @link core/src/store.rs#disk, core/src/store/disk.rs#persist
        self.count();  // @link core/src/store.rs#Store::count
        self.users.entry(name.into()).or_insert(u)
    }
    fn count(&self) -> usize { self.users.len() }
}
