//! Lets the drivers in `experiments/` make a session in Mote's default store.

use std::env::var;
use std::path::Path;

#[tokio::test]
#[ignore = "makes a fixture for the drivers in experiments/"]
async fn seed_session() {
    let get = |name: &str| var(name).unwrap_or_else(|_| panic!("{name} is missing"));
    let (store, directory) = (get("MOTE_SEED_STORE"), get("MOTE_SEED_DIRECTORY"));
    let (id, transcript) = (get("MOTE_SEED_ID"), get("MOTE_SEED_TRANSCRIPT"));
    let paths = [&store, &directory, &transcript].map(|path| Path::new(path.as_str()));
    let count = crate::seeded_store::seed(paths[0], &id, paths[1], paths[2]).await;
    println!("\nseeded {count} records");
}
