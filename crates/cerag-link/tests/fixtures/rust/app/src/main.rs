use shop_core::store::Store;
use shop_core::{version, User};

fn main() {
    let u = User::new("a");  // @link core/src/model.rs#User, core/src/model.rs#User::new
    let v = version();  // @link core/src/lib.rs#version
    let s: Option<Store> = None;  // @link core/src/store.rs#Store
    println!("{v}");  // @none
    helper(&u);  // @link app/src/main.rs#helper
}

fn helper(_u: &User) {}
