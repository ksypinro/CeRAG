pub mod model;
pub mod store;

pub use model::User;

pub fn version() -> &'static str { "1" }
