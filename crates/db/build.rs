//! Rebuilds the crate when a migration is added or changed: `MIGRATOR`
//! embeds the migrations at compile time, and Cargo would not otherwise
//! know it depends on them.

fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
