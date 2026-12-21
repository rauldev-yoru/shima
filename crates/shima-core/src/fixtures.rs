//! Selftest fixtures: one JSON file per component and per surface, plus surface cases that share
//! a scene (`scenes/*.json` + `scene-cases.json`), all compiled in so `shima.exe --selftest` needs
//! no files. [`compose`] runs the same pipeline the island will (validate → arbitrate / queue →
//! layout); the tests below check every fixture on Linux.

use crate::alerts::{AlertQueue, Presence};
use crate::layout::{self, BannerState, Body, Ctx, Frame, TextMeasure};
use crate::pill::PillBoard;
use crate::theme::Theme;
use crate::time::{Clock, Lang, LocalFormat, parse_iso};
use crate::validate::{parse_alert, parse_view};
use crate::view::View;
use serde::Deserialize;
use serde_json::Value;

const FILES: &[(&str, &str)] = &[
    ("component-badge", include_str!("../fixtures/component-badge.json")),
    ("component-button", include_str!("../fixtures/component-button.json")),
    ("component-dot", include_str!("../fixtures/component-dot.json")),
    ("component-empty", include_str!("../fixtures/component-empty.json")),
    ("component-icon", include_str!("../fixtures/component-icon.json")),
    ("component-image", include_str!("../fixtures/component-image.json")),
    ("component-kv", include_str!("../fixtures/component-kv.json")),
    ("component-now-playing", include_str!("../fixtures/component-now-playing.json")),
    ("component-progress", include_str!("../fixtures/component-progress.json")),
    ("component-ring", include_str!("../fixtures/component-ring.json")),
    ("component-row", include_str!("../fixtures/component-row.json")),
    ("component-text", include_str!("../fixtures/component-text.json")),
    ("component-time", include_str!("../fixtures/component-time.json")),
    ("layout-stack-section", include_str!("../fixtures/layout-stack-section.json")),
    ("surface-banner-crit", include_str!("../fixtures/surface-banner-crit.json")),
    ("surface-banner-crit-expanded", include_str!("../fixtures/surface-banner-crit-expanded.json")),
    ("surface-banner-warn", include_str!("../fixtures/surface-banner-warn.json")),
    ("surface-page-stopped", include_str!("../fixtures/surface-page-stopped.json")),
    ("surface-pill-empty", include_str!("../fixtures/surface-pill-empty.json")),
    ("surface-pill-minimal", include_str!("../fixtures/surface-pill-minimal.json")),
    ("surface-pill-music", include_str!("../fixtures/surface-pill-music.json")),
];

/// Shared `now` + `views` of several surface cases.
#[derive(Deserialize)]
struct Scene {
    now: String,
    views: Vec<Value>,
}

/// One entry of `scene-cases.json`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SceneCase {
    name: String,
    scene: String,
    surface: Surface,
    #[serde(default)]
    active: usize,
    #[serde(default)]
    stale: bool,
}

const SCENES: &[(&str, &str)] = &[("two-views", include_str!("../fixtures/scenes/two-views.json"))];
const SCENE_CASES: &str = include_str!("../fixtures/scene-cases.json");

/// Every fixture with its name: the single files, then the scene cases.
pub fn all() -> Result<Vec<(String, Fixture)>, String> {
    let mut out = Vec::new();
    for (name, json) in FILES {
        out.push((name.to_string(), serde_json::from_str(json).map_err(|e| format!("{name}: {e}"))?));
    }
    let cases: Vec<SceneCase> = serde_json::from_str(SCENE_CASES).map_err(|e| format!("scene-cases: {e}"))?;
    for c in cases {
        let (_, json) = SCENES.iter().find(|(s, _)| *s == c.scene).ok_or_else(|| format!("{}: unknown scene {}", c.name, c.scene))?;
        let scene: Scene = serde_json::from_str(json).map_err(|e| format!("{}: {e}", c.scene))?;
        let fx = Fixture {
            surface: c.surface,
            now: scene.now,
            utc_offset_min: Fixture::lima(),
            views: scene.views,
            alerts: Vec::new(),
            active: c.active,
            stale: c.stale,
            expanded: false,
        };
        out.push((c.name, fx));
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    Pill,
    Page,
    Banner,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Fixture {
    pub surface: Surface,
    /// Fixed "now" so time nodes render the same on every run.
    pub now: String,
    #[serde(default = "Fixture::lima")]
    pub utc_offset_min: i32,
    /// `ui/update` snapshots, one per plugin (pill: arbitration order = claim order).
    #[serde(default)]
    pub views: Vec<serde_json::Value>,
    #[serde(default)]
    pub alerts: Vec<FixtureAlert>,
    /// Page surface: index of the page shown across all views' pages (its plugin's tab is active).
    #[serde(default)]
    pub active: usize,
    #[serde(default)]
    pub stale: bool,
    /// Banner surface: hover state with the action buttons.
    #[serde(default)]
    pub expanded: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FixtureAlert {
    pub plugin: String,
    #[serde(default)]
    pub rank: u32,
    pub alert: serde_json::Value,
}

impl Fixture {
    fn lima() -> i32 {
        -300
    }

    pub fn views(&self) -> Result<Vec<View>, String> {
        self.views.iter().map(|v| parse_view(&serde_json::to_vec(v).map_err(|e| e.to_string())?, None).map(|x| x.view).map_err(|e| e.to_string())).collect()
    }
}

/// Lay out the fixture's surface; `local` formats its `clock` / `date` time nodes.
pub fn compose(fx: &Fixture, theme: &Theme, measure: &dyn TextMeasure, local: &dyn LocalFormat) -> Result<Frame, String> {
    let now = parse_iso(&fx.now).ok_or("bad `now`")?;
    let clock = Clock { now_ms: now, utc_offset_min: fx.utc_offset_min };
    let ctx = Ctx { theme, measure, clock, local, received_ms: now, lang: Lang::Es, hover: None, anim: None };
    let views = fx.views()?;
    match fx.surface {
        Surface::Pill => {
            let mut board = PillBoard::default();
            for (i, v) in views.iter().enumerate() {
                board.set(&v.plugin, v.pill.as_ref().map(|p| p.relevance), now + i as i64);
            }
            let owner = board.owner();
            let view = owner.plugin.and_then(|p| views.iter().find(|v| v.plugin == p));
            Ok(layout::pill(view, owner.others, 0, &ctx))
        }
        Surface::Page => {
            let (tab, view, page) =
                views.iter().enumerate().flat_map(|(i, v)| v.pages.iter().map(move |p| (i, v, p))).nth(fx.active).ok_or("`active` is past the last page")?;
            let tabs: Vec<_> = views.iter().map(|v| layout::plugin_tab(&v.plugin, &v.plugin, Some(v), std::ptr::eq(v, view).then_some(page), None)).collect();
            Ok(layout::page(&tabs, tab, Body::Page { view, page, stale: fx.stale }, &ctx))
        }
        Surface::Banner => {
            let mut q = AlertQueue::default();
            for a in &fx.alerts {
                let spec = parse_alert(&serde_json::to_vec(&a.alert).map_err(|e| e.to_string())?, None).map_err(|e| e.to_string())?;
                q.raise(&a.plugin, a.rank, spec, &[], now);
            }
            let local_min = (now / 60_000 + fx.utc_offset_min as i64).rem_euclid(24 * 60) as u16;
            let (live, waiting) = q.banner(now, local_min, Presence::Free).ok_or("no alert reaches the banner")?;
            Ok(layout::banner(&live.spec, waiting, BannerState { expanded: fx.expanded, mute_menu: false, mutable: true }, &ctx))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Rect;
    use crate::layout::fake::FakeMeasure;
    use crate::theme::MIN_CONTRAST;
    use crate::view::Node;
    use std::collections::BTreeSet;

    #[test]
    fn every_fixture_file_is_compiled_in() {
        let stems = |sub: &str| {
            let dir = format!("{}/fixtures/{sub}", env!("CARGO_MANIFEST_DIR"));
            let mut v: Vec<String> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| p.is_file())
                .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        };
        let mut files: Vec<String> = FILES.iter().map(|(n, _)| n.to_string()).chain(["scene-cases".into()]).collect();
        files.sort();
        assert_eq!(stems(""), files);
        assert_eq!(stems("scenes"), SCENES.iter().map(|(n, _)| n.to_string()).collect::<Vec<_>>());
    }

    #[test]
    fn fixtures_cover_every_component() {
        fn walk(n: &Node, seen: &mut BTreeSet<String>) {
            seen.insert(n.type_name().to_owned());
            n.children().into_iter().for_each(|(_, c)| walk(c, seen));
        }
        let mut seen = BTreeSet::new();
        for (_, fx) in all().unwrap() {
            for v in fx.views().unwrap() {
                let pill = v.pill.iter().flat_map(|p| [&p.leading, &p.center, &p.trailing, &p.minimal]).flatten();
                pill.chain(v.pages.iter().flat_map(|p| &p.body)).for_each(|n| walk(n, &mut seen));
            }
        }
        assert_eq!(seen.len(), 17, "{seen:?}");
    }

    #[test]
    fn every_fixture_fits_its_slots_with_readable_text() {
        let theme = Theme::dark();
        for (name, fx) in all().unwrap() {
            let f = compose(&fx, &theme, &FakeMeasure, &crate::time::Plain).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(!f.overflow, "{name}: overflow");
            let shape = Rect::new(0.0, 0.0, f.w, f.h);
            assert!(f.slots.iter().all(|s| shape.contains(s, 0.0)), "{name}: slot outside the shape");
            for p in &f.prims {
                assert!(f.slots.iter().any(|s| s.contains(&p.bounds(), 0.01)), "{name}: {p:?} outside every slot");
            }
            assert!(f.min_contrast() >= MIN_CONTRAST, "{name}: contrast {}", f.min_contrast());
        }
    }
}
