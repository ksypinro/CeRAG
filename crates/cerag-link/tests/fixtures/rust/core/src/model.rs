pub trait Validate {
    fn valid(&self) -> bool;
}

pub struct User {
    pub name: String,
}

impl User {
    pub fn new(name: &str) -> Self {
        User { name: name.to_string() }  // @link core/src/model.rs#User
    }
    pub fn save(&self) -> bool {
        self.valid()  // @link core/src/model.rs#User::valid
    }
}

impl Validate for User {
    fn valid(&self) -> bool { !self.name.is_empty() }
}
