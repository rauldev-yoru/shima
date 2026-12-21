//! Built-in `clock`: owns the pill with relevance 0, so any other plugin with a pill wins. It
//! publishes one view at start and never ticks: the host advances its `time` nodes (the pill's
//! short time without seconds, one frame per minute on the minute; the page's long date and time)
//! in the user's Windows formats.

use shima_plugin::view::View;
use shima_plugin::{Host, InitializeParams, Link, Plugin};
use std::time::Duration;

pub const ID: &str = "clock";

struct Clock;

/// The clock's only view; `es`: page title in Spanish (the host's locale), else English. Parsed
/// from text through the same `from_slice` the host validates views with: `json!` + `from_value`
/// cost ~33 KB of the shipped exe (the macro's code plus a Value deserializer per view type).
pub fn view(es: bool) -> View {
    let v = format!(
        r#"{{"shima":"view/1","rev":1,"pill":{{"relevance":0,"center":{{"type":"time","id":"time","format":"clock"}}}},
        "pages":[{{"id":"today","title":"{}","icon":{{"glyph":"Clock"}},"body":[
        {{"type":"time","id":"now","format":"clock","style":"title"}},
        {{"type":"time","id":"date","format":"date","style":"body","tone":"secondary"}}]}}]}}"#,
        if es { "Reloj" } else { "Clock" }
    );
    serde_json::from_slice(v.as_bytes()).expect("the clock's view is a valid view/1")
}

impl Plugin for Clock {
    fn start(&mut self, host: &mut Host, init: &InitializeParams) -> Option<Duration> {
        host.update(view(super::is_es(&init.locale)));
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
