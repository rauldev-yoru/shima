//! The plugins compiled into Shima, each a `shima_plugin::Plugin` served on its own thread of
//! the island ([`crate::host::inproc`]): the same API, messages and rules as an installed plugin.
//! Their manifests are embedded in `shima-core` (`shima_core::builtin`), so shima-settings lists
//! them too.

pub mod clock;

use crate::host::Builtin;
use crate::host::inproc::Run;

fn run_of(id: &str) -> Option<Run> {
    match id {
        clock::ID => Some(clock::run),
        _ => None,
    }
}

/// Every built-in with its body.
pub fn all() -> Vec<Builtin> {
    shima_core::builtin::manifests().into_iter().filter_map(|manifest| Some(Builtin { run: run_of(&manifest.id)?, manifest })).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_embedded_manifest_has_a_body() {
        assert_eq!(super::all().len(), shima_core::builtin::manifests().len());
    }
}
