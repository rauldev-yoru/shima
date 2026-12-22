//! Portable core of Shima: view schema v1, validation, layout in DIPs, diffing, rate limits,
//! alert queue and pill arbitration, plus the plugin protocol (framing, messages, the host-side
//! session state machine), manifests, consent records, settings schemas and the restart policy. No platform code: the Windows island
//! paints what [`layout`] produces and runs plugins through [`session`]; everything here is
//! unit-tested on Linux.

pub mod alerts;
pub mod builtin;
pub mod consent;
pub mod diff;
#[cfg(any(test, feature = "fixtures"))]
pub mod fixtures;
pub mod icons;
pub mod layout;
pub mod lyrics;
pub mod manifest;
pub mod pill;
pub mod protocol;
pub mod rate;
pub mod session;
pub mod settings;
pub mod supervise;
pub mod theme;
pub mod time;
pub mod validate;
pub mod view;
