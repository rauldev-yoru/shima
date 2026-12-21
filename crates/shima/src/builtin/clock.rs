//! Built-in `clock`: owns the pill with relevance 0, so any other plugin with a pill wins. It
//! publishes one view at start and never ticks: the host advances its `time` nodes (the pill's
//! short time without seconds, one frame per minute on the minute; the page's long date and time)
//! in the user's Windows formats.

use shima_plugin::view::View;
use shima_plugin::{Host, InitializeParams, Link, Plugin};
use std::time::Duration;

pub const ID: &str = "clock";

struct Clock;

/// The clock's only view; `es`: page title in Spanish (the host's locale), else English.
pub fn view(es: bool) -> View {
    let v = serde_json::json!({"shima": "view/1", "rev": 1,
        "pill": {"relevance": 0, "center": {"type": "time", "id": "time", "format": "clock"}},
        "pages": [{"id": "today", "title": if es { "Reloj" } else { "Clock" }, "icon": {"glyph": "Clock"}, "body": [
            {"type": "time", "id": "now", "format": "clock", "style": "title"},
            {"type": "time", "id": "date", "format": "date", "style": "body", "tone": "secondary"}]}]});
    serde_json::from_value(v).expect("the clock's view is a valid view/1")
}

impl Plugin for Clock {
    fn start(&mut self, host: &mut Host, init: &InitializeParams) -> Option<Duration> {
        host.update(view(!init.locale.to_ascii_lowercase().starts_with("en")));
        None
    }

    fn tick(&mut self, _host: &mut Host) -> Option<Duration> {
        None
    }
}

pub fn run(link: Link) -> i32 {
    shima_plugin::serve(ID, env!("CARGO_PKG_VERSION"), Clock, link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_passes_the_hosts_validation() {
        let json = serde_json::to_vec(&view(true)).unwrap();
        let v = shima_core::validate::parse_view(&json, None).unwrap().view;
        assert_eq!(v.pill.map(|p| p.relevance), Some(0));
    }
}
