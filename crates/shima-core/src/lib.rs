//! Portable core of Shima: view schema v1, validation, layout in DIPs, diffing, rate limits,
//! alert queue and pill arbitration. No platform code: the Windows island paints what
//! [`layout`] produces, and everything here is unit-tested on Linux.

pub mod alerts;
pub mod diff;
#[cfg(any(test, feature = "fixtures"))]
pub mod fixtures;
pub mod icons;
pub mod layout;
pub mod pill;
pub mod rate;
pub mod theme;
pub mod time;
pub mod validate;
pub mod view;
