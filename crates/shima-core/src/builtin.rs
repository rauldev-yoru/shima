//! The plugins compiled into Shima (the clock, music; Windows notifications in a later phase):
//! their manifests, embedded, so the island and shima-settings list the same ones. They are
//! trusted (part of the app: no consent dialog) but still declare what they use, and the user can
//! turn each one off.

use crate::manifest::{Manifest, parse_builtin};

const MANIFESTS: &[&str] = &[include_str!("../builtins/clock.json"), include_str!("../builtins/music.json")];

pub fn manifests() -> Vec<Manifest> {
    MANIFESTS.iter().filter_map(|m| parse_builtin(m.as_bytes(), env!("CARGO_PKG_VERSION")).ok()).collect()
}

pub fn is_builtin(id: &str) -> bool {
    manifests().iter().any(|m| m.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Program;

    #[test]
    fn every_embedded_manifest_is_a_valid_built_in() {
        let all = manifests();
        assert_eq!(all.len(), MANIFESTS.len());
        assert!(all.iter().all(|m| m.entry.program == Program::Builtin && m.version == env!("CARGO_PKG_VERSION")));
        assert!(is_builtin("clock") && !is_builtin("hello"));
    }
}
