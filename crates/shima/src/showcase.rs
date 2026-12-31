//! Documentation showcase (dev only): `shima.exe --selftest <dir> --showcase <file>` renders the
//! scenes of a showcase file (`crates/shima-core/fixtures/showcase/*.json`) offscreen, the way the
//! island composes them, plus the frames of the island's shape spring between scenes, for the
//! README and the plugin guide (`tools/docs_images.py` turns them into `docs/images/`). Nothing
//! here changes what the island does: it only feeds `crate::ui` the same inputs a live island has.
//!
//! The file is portable data: plugins (a `view/1`, or the built-in clock or music views built
//! from a few fields), shots (which plugins, the UI state, alerts) and animations (a list of
//! shots with how long each is held). Every content is made up.

use crate::builtin::music::{
    self,
    lyrics::Show,
    model::{Controls, Shown, Snap},
};
use crate::host::{Face, Health};
use crate::model::{Morph, Shape, Style};
use crate::ui::{Question, Scene, Surface, Ui};
use serde::Deserialize;
use serde_json::Value;
use shima_core::alerts::{AlertQueue, Presence};
use shima_core::layout::{Frame, TextMeasure};
use shima_core::pill::PillBoard;
use shima_core::theme::Theme;
use shima_core::time::{Clock, LocalFormat, parse_iso};
use shima_core::validate::parse_view;
use shima_core::view::{LyricLine, View};
use std::sync::Arc;

/// Longest a transition may spring before the sequence gives up on it (it settles in ~0.5 s).
const MAX_TRANSITION_MS: u32 = 3_000;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Showcase {
    /// Fixed "now" (ISO 8601), so time nodes read the same on every run.
    pub now: String,
    /// Windows locale the built-in clock is formatted in (its own data, never the user's).
    #[serde(default)]
    pub clock_locale: Option<String>,
    pub plugins: Vec<PluginSpec>,
    pub shots: Vec<Shot>,
    #[serde(default)]
    pub animations: Vec<Animation>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginSpec {
    pub id: String,
    pub name: String,
    #[serde(default = "running")]
    pub health: String,
    /// The plugin's `icon.svg` (it goes through the host's own loader and rules).
    #[serde(default)]
    pub icon_svg: Option<String>,
    /// A `view/1` snapshot as the plugin would send it.
    #[serde(default)]
    pub view: Option<Value>,
    /// The built-in clock's view.
    #[serde(default)]
    pub clock: bool,
    /// The built-in music view of a made-up track.
    #[serde(default)]
    pub music: Option<MusicSpec>,
}

fn running() -> String {
    "running".into()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MusicSpec {
    pub title: String,
    pub artist: String,
    /// The player's name as Windows would register it.
    pub app: String,
    pub position_s: u32,
    pub duration_s: u32,
    #[serde(default = "yes")]
    pub playing: bool,
    /// Made-up timed lines (`[t_ms, text]`); none = no lyrics.
    #[serde(default)]
    pub lyrics: Vec<(u32, String)>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiSpec {
    #[serde(default)]
    pub expanded: bool,
    #[serde(default)]
    pub tab: Option<String>,
    #[serde(default)]
    pub hovering: bool,
    #[serde(default)]
    pub mute_menu: bool,
    /// Box id under the mouse.
    #[serde(default)]
    pub hover: Option<String>,
    /// The first-use question for a URI scheme: `[plugin, scheme, uri]`.
    #[serde(default)]
    pub question: Option<(String, String, String)>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShotAlert {
    pub plugin: String,
    pub alert: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shot {
    pub name: String,
    /// Plugin ids on the island, in the user's order (default: every plugin of the file).
    #[serde(default)]
    pub cast: Option<Vec<String>>,
    #[serde(default)]
    pub ui: UiSpec,
    #[serde(default)]
    pub alerts: Vec<ShotAlert>,
    /// How long ago the views arrived (a view older than its `stale_after_s` is marked).
    #[serde(default)]
    pub age_ms: i64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Animation {
    pub name: String,
    #[serde(default = "fps")]
    pub fps: u32,
    /// DPI of the frames (a smaller one keeps an animated GIF small).
    #[serde(default = "anim_dpi")]
    pub dpi: u32,
    /// `[shot name, hold ms]`: each shot is held that long once its shape settled.
    pub steps: Vec<(String, u32)>,
    /// The island's style (`notch` or `island`), as the user's setting picks it.
    #[serde(default)]
    pub style: Style,
}

fn fps() -> u32 {
    25
}

fn anim_dpi() -> u32 {
    120
}

/// The plugins of a showcase with their views parsed and validated like the host does.
pub struct World {
    pub now_ms: i64,
    pub ids: Vec<String>,
    pub names: Vec<String>,
    pub health: Vec<Health>,
    pub views: Vec<Option<View>>,
    pub svgs: Vec<Option<Arc<[u8]>>>,
}

fn health(s: &str) -> Result<Health, String> {
    Ok(match s {
        "running" => Health::Running,
        "starting" => Health::Starting,
        "restarting" => Health::Restarting,
        "stopped" => Health::Stopped,
        "failed" => Health::Failed,
        "needs_settings" => Health::NeedsSettings,
        other => return Err(format!("unknown health {other}")),
    })
}

/// A view as the host accepts it (the same validation; a few made-up schemes are allowed).
fn validated(v: &Value) -> Result<View, String> {
    let bytes = serde_json::to_vec(v).map_err(|e| e.to_string())?;
    parse_view(&bytes, Some(&["shima-demo"])).map(|v| v.view).map_err(|e| e.to_string())
}

impl Showcase {
    pub fn parse(json: &str) -> Result<Self, String> {
        let s: Showcase = serde_json::from_str(json).map_err(|e| e.to_string())?;
        for a in &s.animations {
            if a.fps == 0 || a.fps > 60 || a.steps.is_empty() || !(96..=288).contains(&a.dpi) {
                return Err(format!("animation {}: fps 1-60, dpi 96-288 and at least one step", a.name));
            }
            if let Some((missing, _)) = a.steps.iter().find(|(shot, _)| !s.shots.iter().any(|x| &x.name == shot)) {
                return Err(format!("animation {}: no shot {missing}", a.name));
            }
        }
        Ok(s)
    }

    /// Build every plugin's view. `art`: the music view's album art (a `data:` URI from the
    /// island's art pipeline), `icon`: the host's icon loader for an inline `icon.svg`.
    pub fn world(&self, art: Option<Arc<str>>, icon: impl Fn(&str, &str) -> Option<Arc<[u8]>>) -> Result<World, String> {
        let now_ms = parse_iso(&self.now).ok_or("bad `now`")?;
        let mut w = World { now_ms, ids: Vec::new(), names: Vec::new(), health: Vec::new(), views: Vec::new(), svgs: Vec::new() };
        for p in &self.plugins {
            let view = if p.clock {
                Some(validated(&serde_json::to_value(crate::builtin::clock::view(true)).map_err(|e| e.to_string())?)?)
            } else if let Some(m) = &p.music {
                let snap = Snap {
                    key: 1,
                    app: "Shima.DemoPlayer".into(),
                    registered_name: Some(m.app.clone()),
                    title: m.title.clone(),
                    artist: m.artist.clone(),
                    playing: m.playing,
                    controls: Controls { prev: true, toggle: true, next: true },
                    rate: 1.0,
                    position_ms: i64::from(m.position_s) * 1000,
                    duration_ms: i64::from(m.duration_s) * 1000,
                    updated_ms: 0,
                    art: art.clone(),
                    ..Snap::default()
                };
                let pos = i64::from(m.position_s) * 1000;
                let shown = Shown { snap, epoch: 1, pos_ms: pos, at_ms: 0, paused_since: (!m.playing).then_some(0), stale_anchor: None };
                let lines: Vec<LyricLine> = m.lyrics.iter().map(|(t_ms, text)| LyricLine { t_ms: *t_ms, text: text.clone() }).collect();
                let show = if lines.is_empty() { Show::None } else { Show::Lines { lines: &lines, offset_ms: 0, pill: true, track: 1 } };
                Some(validated(&serde_json::to_value(music::view(Some(&shown), 0, true, true, show)).map_err(|e| e.to_string())?)?)
            } else {
                p.view.as_ref().map(validated).transpose()?
            };
            w.ids.push(p.id.clone());
            w.names.push(p.name.clone());
            w.health.push(health(&p.health)?);
            w.views.push(view);
            w.svgs.push(p.icon_svg.as_deref().and_then(|s| icon(&p.id, s)));
        }
        Ok(w)
    }

    pub fn shot(&self, name: &str) -> Option<(usize, &Shot)> {
        self.shots.iter().enumerate().find(|(_, s)| s.name == name)
    }

    /// Compose a shot with `crate::ui`, as the island does: its surface and frame.
    pub fn compose(&self, world: &World, shot: &Shot, theme: &Theme, measure: &dyn TextMeasure, local: &dyn LocalFormat) -> Result<(Surface, Frame), String> {
        let now = world.now_ms;
        let cast: Vec<usize> = match &shot.cast {
            Some(ids) => ids.iter().map(|id| world.ids.iter().position(|x| x == id).ok_or(format!("{}: no plugin {id}", shot.name))).collect::<Result<_, _>>()?,
            None => (0..world.ids.len()).collect(),
        };
        let received = now - shot.age_ms;
        let faces: Vec<Face> = cast
            .iter()
            .map(|&i| Face {
                id: &world.ids[i],
                name: &world.names[i],
                health: world.health[i],
                view: world.views[i].as_ref(),
                received_ms: received,
                svg: world.svgs[i].clone(),
            })
            .collect();
        let mut pills = PillBoard::default();
        pills.set_order(&cast.iter().map(|&i| world.ids[i].clone()).collect::<Vec<_>>());
        for f in &faces {
            pills.set(f.id, f.view.and_then(|v| v.pill.as_ref()).map(|p| p.relevance), now);
        }
        let mut q = AlertQueue::default();
        for a in &shot.alerts {
            let rank = cast.iter().position(|&i| world.ids[i] == a.plugin).unwrap_or(0) as u32;
            let spec = serde_json::from_value(a.alert.clone()).map_err(|e| format!("{}: {e}", shot.name))?;
            q.raise(&a.plugin, rank, spec, &[], now);
        }
        let banner = q.banner(now, 12 * 60, Presence::Free).map(|(l, n)| (l.clone(), n));
        let u = &shot.ui;
        let question = match &u.question {
            Some((plugin, scheme, uri)) => {
                let name = world.ids.iter().position(|x| x == plugin).map(|i| world.names[i].clone()).ok_or(format!("{}: no plugin {plugin}", shot.name))?;
                Some(Question { plugin: plugin.clone(), name, scheme: scheme.clone(), uri: uri.clone() })
            }
            None => None,
        };
        let ui = Ui { expanded: u.expanded, tab: u.tab.clone(), hovering: u.hovering, mute_menu: u.mute_menu, hover: u.hover.clone(), question, ..Ui::default() };
        let scene = Scene {
            faces: &faces,
            owner: pills.owner(),
            banner: banner.as_ref().map(|(l, n)| (l, *n)),
            listed: q.listed(),
            clock: Clock { now_ms: now, utc_offset_min: -300 },
            local,
            theme,
            measure,
            anim: None,
        };
        Ok(ui.compose(&scene))
    }
}

/// One frame of an animation: the shot whose content is drawn, the shape the spring is at, the
/// content's opacity (it fades in as the shape closes on its target, like the island) and how
/// long the frame stays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimFrame {
    pub step: usize,
    pub shape: Shape,
    pub alpha: f32,
    pub ms: u32,
}

/// The frames of `targets` (`(shape, hold ms)` per step) at `fps`: the first shape held, then
/// the island's own spring (`Morph`, the same stiffness and damping) to each next one, one frame
/// per `1/fps` s, the settled frame held for its step's time.
pub fn sequence(targets: &[(Shape, u32)], fps: u32) -> Vec<AnimFrame> {
    let Some(&(first, hold)) = targets.first() else { return Vec::new() };
    let dt_ms = 1000 / fps.max(1);
    let mut out = vec![AnimFrame { step: 0, shape: first, alpha: 1.0, ms: hold.max(dt_ms) }];
    let mut morph = Morph::new(first);
    for (step, &(target, hold)) in targets.iter().enumerate().skip(1) {
        let from = morph.shape();
        morph.set_target(target);
        let mut spent = 0;
        while !morph.settled() && spent < MAX_TRANSITION_MS {
            morph.step(dt_ms as f32 / 1000.0);
            spent += dt_ms;
            out.push(AnimFrame { step, shape: morph.shape(), alpha: morph.closeness(from), ms: dt_ms });
        }
        if out.last().is_some_and(|f| f.step == step) {
            if let Some(f) = out.last_mut() {
                f.ms += hold;
            }
        } else {
            // Same shape as before: only the content changes.
            out.push(AnimFrame { step, shape: target, alpha: 1.0, ms: hold.max(dt_ms) });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use shima_core::layout::fake::FakeMeasure;
    use shima_core::time::Plain;

    const DOCS: &str = include_str!("../../shima-core/fixtures/showcase/showcase.json");

    #[test]
    fn the_docs_showcase_parses_validates_and_composes_every_shot() {
        let s = Showcase::parse(DOCS).unwrap();
        let w = s.world(None, |_, svg| Some(Arc::from(svg.as_bytes()))).unwrap();
        assert!(w.views.iter().all(Option::is_some) || w.health.iter().any(|h| *h != Health::Running));
        let theme = Theme::dark();
        for shot in &s.shots {
            let (_, f) = s.compose(&w, shot, &theme, &FakeMeasure, &Plain).unwrap_or_else(|e| panic!("{}: {e}", shot.name));
            assert!(f.w > 0.0 && f.h > 0.0, "{}", shot.name);
            assert!(!f.overflow, "{}: the layout overflows", shot.name);
        }
        let names: std::collections::HashSet<_> = s.shots.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names.len(), s.shots.len(), "shot names are unique (they are file names)");
    }

    #[test]
    fn showcase_content_is_made_up() {
        // The repo is public: no user folders, tailnet or private-network addresses in the docs
        // scenes, and links only to the reserved example domain.
        let lower = DOCS.to_lowercase();
        for word in ["\\users\\", ".ts.net", "tailscale", "192.168.", "://10.", "localhost"] {
            assert!(!lower.contains(word), "{word}");
        }
        for url in lower.split("https://").skip(1) {
            assert!(url.starts_with("example.org/") || url.starts_with("example.org\""), "{url}");
        }
    }

    #[test]
    fn a_sequence_holds_springs_and_settles_on_each_target() {
        let pill = crate::model::pill(Style::Notch);
        let page = crate::model::target_shape(Style::Notch, Surface::Page, 380.0, 240.0, 26.0);
        let f = sequence(&[(pill, 1000), (page, 2000), (pill, 500)], 25);
        assert_eq!(f[0], AnimFrame { step: 0, shape: pill, alpha: 1.0, ms: 1000 });
        let expand: Vec<_> = f.iter().filter(|x| x.step == 1).collect();
        assert!((5..40).contains(&expand.len()), "{} frames", expand.len());
        assert!(expand.windows(2).all(|p| p[1].alpha >= p[0].alpha - 0.2), "the content fades in");
        let last = expand.last().unwrap();
        assert_eq!((last.shape, last.alpha, last.ms), (page, 1.0, 40 + 2000));
        assert!(expand.iter().any(|x| x.shape.h > page.h), "the spring overshoots a little");
        assert_eq!(f.last().unwrap().shape, pill);
        // A step with the same shape is one frame of new content.
        let g = sequence(&[(pill, 100), (pill, 300)], 25);
        assert_eq!(g.len(), 2);
        assert_eq!(g[1], AnimFrame { step: 1, shape: pill, alpha: 1.0, ms: 300 });
    }

    #[test]
    fn a_showcase_refuses_unknown_shots_and_styles_in_animations() {
        let bad = r#"{"now": "2026-12-17T14:40:51-05:00", "plugins": [], "shots": [{"name": "a"}], "animations": [{"name": "x", "steps": [["b", 100]]}]}"#;
        assert!(Showcase::parse(bad).unwrap_err().contains("no shot b"));
        assert!(Showcase::parse(&bad.replace(r#"["b", 100]]"#, r#"["a", 100]], "style": "pill""#)).is_err());
    }
}
