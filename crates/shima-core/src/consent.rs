//! Consent records (`%LOCALAPPDATA%\Shima\consent.json`, machine-local like the plugins they
//! approve): which discovered plugins the user approved, bound to [`Manifest::consent_hash`] and
//! to the identity of the folder approved, and whether they are enabled. A plugin without a
//! record, whose manifest changed what it may do since the approval, or whose folder is not the
//! one approved (deleted and installed again) never runs.

use crate::manifest::Manifest;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub hash: String,
    /// Identity of the plugin folder at approval time (volume + file index on Windows): a folder
    /// deleted and created again under the same id is another plugin.
    pub folder: String,
    pub enabled: bool,
    #[serde(rename = "approvedAt")]
    pub approved_at_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsentFile {
    #[serde(default)]
    pub plugins: BTreeMap<String, Record>,
}

/// The `open_uri` schemes the user confirmed in the island at their first use (decision Q6),
/// for the approval they were confirmed under.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Confirmed {
    pub hash: String,
    #[serde(rename = "approvedAt")]
    pub approved_at_ms: i64,
    pub schemes: Vec<String>,
}

/// The island's own `%LOCALAPPDATA%\Shima\schemes.json`, `{id: Confirmed}`. Only the island
/// writes it, so a confirmation can't race shima-settings rewriting consent.json (and undo a
/// revoke); an entry counts only while its hash and approval time match the plugin's consent
/// record, so a revoke or a new approval forgets it without anyone touching this file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SchemeFile(pub BTreeMap<String, Confirmed>);

impl SchemeFile {
    /// A corrupt file confirms nothing (the island asks again).
    pub fn parse(bytes: &[u8]) -> SchemeFile {
        serde_json::from_slice(bytes).unwrap_or_default()
    }

    fn current(&self, id: &str, r: &Record) -> Option<&Confirmed> {
        self.0.get(id).filter(|c| c.hash == r.hash && c.approved_at_ms == r.approved_at_ms)
    }

    /// `id`, approved as `r`, may open `scheme` without asking.
    pub fn confirmed(&self, id: &str, r: &Record, scheme: &str) -> bool {
        self.current(id, r).is_some_and(|c| c.schemes.iter().any(|s| s.eq_ignore_ascii_case(scheme)))
    }

    /// Remember the user's yes for `id` under its approval `r` (an entry of an older approval
    /// starts over).
    pub fn confirm(&mut self, id: &str, r: &Record, scheme: &str) {
        let mut schemes = self.current(id, r).map(|c| c.schemes.clone()).unwrap_or_default();
        if !schemes.iter().any(|s| s.eq_ignore_ascii_case(scheme)) {
            schemes.push(scheme.to_ascii_lowercase());
        }
        self.0.insert(id.into(), Confirmed { hash: r.hash.clone(), approved_at_ms: r.approved_at_ms, schemes });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Consent {
    /// Never approved, or approved for a folder that no longer exists.
    Pending,
    /// Approved for another manifest: what it may do changed, so it waits for a new approval.
    Changed,
    Disabled,
    Approved,
}

impl Consent {
    pub fn runs(self) -> bool {
        self == Consent::Approved
    }
}

impl ConsentFile {
    /// A corrupt file means no consent at all (fails closed).
    pub fn parse(bytes: &[u8]) -> ConsentFile {
        serde_json::from_slice(bytes).unwrap_or_default()
    }

    /// `folder`: the identity of the folder `m` was read from (`None` when it can't be read).
    pub fn decide(&self, m: &Manifest, folder: Option<&str>) -> Consent {
        match self.plugins.get(&m.id) {
            None => Consent::Pending,
            // A stale record (its folder was removed) is ignored, never deleted on its own.
            Some(r) if folder != Some(r.folder.as_str()) => Consent::Pending,
            Some(r) if r.hash != m.consent_hash() => Consent::Changed,
            Some(r) if !r.enabled => Consent::Disabled,
            Some(_) => Consent::Approved,
        }
    }

    /// Approve `m`, read from the folder `folder` identifies, as it is now (enabled).
    pub fn approve(&mut self, m: &Manifest, folder: &str, now_ms: i64) {
        self.plugins.insert(m.id.clone(), Record { hash: m.consent_hash(), folder: folder.into(), enabled: true, approved_at_ms: now_ms });
    }

    /// Enable or disable an approved plugin; `false` when there is no record.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> bool {
        self.plugins.get_mut(id).map(|r| r.enabled = enabled).is_some()
    }

    pub fn revoke(&mut self, id: &str) {
        self.plugins.remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::parse;

    #[test]
    fn approval_runs_until_the_manifest_or_its_folder_changes_or_the_user_disables_it() {
        let m = |perms: &str| {
            parse(format!(r#"{{"id": "demo", "name": "Demo", "version": "1.0.0", "shimaApi": 1, "entry": "demo.exe", "permissions": {perms}}}"#).as_bytes(), "0.1.0")
                .unwrap()
        };
        let (old, new) = (m(r#"["alerts"]"#), m(r#"["alerts", "clipboard.write"]"#));
        let mut c = ConsentFile::parse(b"not json");
        assert_eq!(c.decide(&old, Some("f1")), Consent::Pending);
        c.approve(&old, "f1", 1);
        assert_eq!(c.decide(&old, Some("f1")), Consent::Approved);
        assert_eq!(c.decide(&new, Some("f1")), Consent::Changed);
        assert_eq!(c.decide(&old, Some("f2")), Consent::Pending, "reinstalled under the same id");
        assert_eq!(c.decide(&old, None), Consent::Pending);
        assert!(c.set_enabled("demo", false));
        assert_eq!(c.decide(&old, Some("f1")), Consent::Disabled);
        let round = ConsentFile::parse(serde_json::to_string(&c).unwrap().as_bytes());
        assert_eq!(round, c);
        c.revoke("demo");
        assert_eq!(c.decide(&old, Some("f1")), Consent::Pending);
        assert!(!c.set_enabled("demo", true));
    }

    #[test]
    fn a_confirmed_scheme_lasts_only_as_long_as_the_approval_it_was_given_under() {
        let m = parse(br#"{"id": "demo", "name": "Demo", "version": "1.0.0", "shimaApi": 1, "entry": "demo.exe", "uriSchemes": ["example"]}"#, "0.1.0").unwrap();
        let mut c = ConsentFile::default();
        c.approve(&m, "f1", 1);
        let mut s = SchemeFile::parse(b"not json");
        s.confirm("demo", &c.plugins["demo"], "Example");
        assert!(s.confirmed("demo", &c.plugins["demo"], "example"));
        assert_eq!(SchemeFile::parse(serde_json::to_string(&s).unwrap().as_bytes()), s);
        c.approve(&m, "f1", 2);
        assert!(!s.confirmed("demo", &c.plugins["demo"], "example"), "approved again (or revoked and approved): asked again");
    }
}
