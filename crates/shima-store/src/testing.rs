//! One temporary data folder for the tests of every crate (feature `test-util`).

use crate::Store;
use std::path::PathBuf;

/// A [`Store`] under a fresh temporary folder, removed on drop whatever the test's outcome.
/// `root` also holds anything else a test needs on disk (plugin folders outside the store).
pub struct TempStore {
    pub root: PathBuf,
    pub store: Store,
}

impl TempStore {
    pub fn new(name: &str) -> TempStore {
        let root = std::env::temp_dir().join(format!("shima-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("temp dir");
        TempStore { store: Store::under(&root), root }
    }
}

impl Drop for TempStore {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
