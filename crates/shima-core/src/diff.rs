//! Snapshot store + diff by stable node id. Each `ui/update` replaces the plugin's whole view;
//! the host compares it with the last good one and redraws only a visible surface that changed.

use crate::view::{Kind, Node, Pill, View, node_path};
use std::collections::{BTreeMap, BTreeSet};

/// What changed between two snapshots.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dirty {
    pub pill: bool,
    /// [`crate::layout::Anim::changed`] keys of the pill's nodes that are new or changed: only
    /// they restart their animation (a pulsing dot beside a ticking text keeps its 3 pulses).
    pub pill_nodes: BTreeSet<String>,
    /// Page ids whose content (or the shared tab row) changed.
    pub pages: BTreeSet<String>,
    /// Node ids changed, added or removed.
    pub nodes: BTreeSet<String>,
}

/// Surface currently on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visible<'a> {
    Pill,
    Page(&'a str),
    /// Banner or nothing from this plugin on screen.
    Other,
}

impl Dirty {
    pub fn is_empty(&self) -> bool {
        !self.pill && self.pages.is_empty() && self.nodes.is_empty()
    }

    /// Does the visible surface need a frame? Hidden surfaces only update the model.
    pub fn needs_frame(&self, visible: Visible) -> bool {
        match visible {
            Visible::Pill => self.pill,
            Visible::Page(id) => self.pages.contains(id),
            Visible::Other => false,
        }
    }
}

/// Own props of a node; containers compare their children's ids, not the children themselves
/// (a changed child is reported under its own id).
fn shallow_eq(a: &Node, b: &Node) -> bool {
    let ids = |v: &[Node]| v.iter().map(|n| n.id.clone()).collect::<Vec<_>>();
    match (&a.kind, &b.kind) {
        (Kind::Stack(x), Kind::Stack(y)) => (x.dir, x.gap, x.align) == (y.dir, y.gap, y.align) && ids(&x.children) == ids(&y.children),
        (Kind::Section(x), Kind::Section(y)) => x.title == y.title && x.trailing == y.trailing && ids(&x.children) == ids(&y.children),
        _ => a == b,
    }
}

/// id (explicit or positional) -> (page id, node).
fn index(v: &View) -> BTreeMap<String, (&str, &Node)> {
    fn walk<'v>(out: &mut BTreeMap<String, (&'v str, &'v Node)>, page: &'v str, path: String, n: &'v Node) {
        for (seg, c) in n.children() {
            walk(out, page, node_path(&path, seg), c);
        }
        out.insert(n.id.clone().unwrap_or(path), (page, n));
    }
    let mut out = BTreeMap::new();
    for p in &v.pages {
        for (i, n) in p.body.iter().enumerate() {
            walk(&mut out, &p.id, node_path(&p.id, i), n);
        }
    }
    out
}

/// The pill's nodes by the key the layout animates them under: their id, else their slot path.
fn pill_index(p: Option<&Pill>) -> BTreeMap<String, &Node> {
    let Some(p) = p else { return BTreeMap::new() };
    [(&p.leading, "pill/leading"), (&p.center, "pill/center"), (&p.trailing, "pill/trailing"), (&p.minimal, "pill/minimal")]
        .into_iter()
        .filter_map(|(n, path)| n.as_ref().map(|n| (n.id.clone().unwrap_or_else(|| path.to_owned()), n)))
        .collect()
}

fn changed_pill_nodes(old: Option<&Pill>, new: Option<&Pill>) -> BTreeSet<String> {
    let before = pill_index(old);
    pill_index(new).into_iter().filter(|(k, n)| before.get(k) != Some(n)).map(|(k, _)| k).collect()
}

pub fn diff(old: Option<&View>, new: &View) -> Dirty {
    let Some(old) = old else {
        let (pages, nodes) = (new.pages.iter().map(|p| p.id.clone()).collect(), index(new).into_keys().collect());
        return Dirty { pill: new.pill.is_some(), pill_nodes: changed_pill_nodes(None, new.pill.as_ref()), pages, nodes };
    };
    // The pill also shows the line being sung of a `now_playing` on a page (`lyrics.pill`).
    let lyrics_moved = new.pill.is_some() && crate::lyrics::pill_source(old) != crate::lyrics::pill_source(new);
    let mut d = Dirty { pill: old.pill != new.pill || lyrics_moved, pill_nodes: changed_pill_nodes(old.pill.as_ref(), new.pill.as_ref()), ..Default::default() };
    let header = |v: &View| v.pages.iter().map(|p| (p.id.clone(), p.title.clone(), p.icon.clone(), p.attention)).collect::<Vec<_>>();
    if header(old) != header(new) {
        // The tab row is drawn on every page.
        d.pages.extend(old.pages.iter().chain(&new.pages).map(|p| p.id.clone()));
    }
    let (a, b) = (index(old), index(new));
    for (id, (page, n)) in &b {
        if a.get(id).is_none_or(|(p, o)| p != page || !shallow_eq(o, n)) {
            d.nodes.insert(id.clone());
            d.pages.insert((*page).to_owned());
        }
    }
    for (id, (page, _)) in &a {
        if !b.contains_key(id) {
            d.nodes.insert(id.clone());
            d.pages.insert((*page).to_owned());
        }
    }
    // Body order changes move siblings even when every node is unchanged.
    for p in &new.pages {
        let order = |v: &View| v.pages.iter().find(|q| q.id == p.id).map(|q| q.body.iter().map(|n| n.id.clone()).collect::<Vec<_>>());
        if order(old) != order(new) {
            d.pages.insert(p.id.clone());
        }
    }
    d
}

/// Why a snapshot was not applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejected {
    /// `rev` not newer than the last applied one (out of order or replayed).
    StaleRev { last: u64 },
}

/// Last good snapshot of one plugin.
#[derive(Clone, Debug, Default)]
pub struct ViewSlot {
    pub view: Option<View>,
    pub received_ms: i64,
}

impl ViewSlot {
    /// Forget the last snapshot: a restarted plugin starts its `rev` again from 1.
    pub fn reset(&mut self) {
        self.view = None;
    }

    pub fn apply(&mut self, new: View, now_ms: i64) -> Result<Dirty, Rejected> {
        if let Some(old) = &self.view
            && new.rev <= old.rev
        {
            return Err(Rejected::StaleRev { last: old.rev });
        }
        let d = diff(self.view.as_ref(), &new);
        self.view = Some(new);
        self.received_ms = now_ms;
        Ok(d)
    }

    /// The host changed the applied snapshot itself (a `plugin://` image it loaded): same `rev`.
    pub fn refresh(&mut self, new: View) -> Dirty {
        let d = diff(self.view.as_ref(), &new);
        self.view = Some(new);
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validate::parse_view;
    use serde_json::json;

    fn v(rev: u64, ram: &str, title: &str) -> View {
        let j = json!({"shima": "view/1", "rev": rev, "pill": {"relevance": 10, "center": {"type": "text", "text": "x"}},
            "pages": [
                {"id": "a", "title": title, "body": [{"type": "stack", "id": "s", "dir": "h", "children": [
                    {"type": "text", "id": "ram", "text": ram}, {"type": "text", "id": "cpu", "text": "1%"}]}]},
                {"id": "b", "title": "B", "body": [{"type": "text", "text": "static"}]}]});
        parse_view(&serde_json::to_vec(&j).unwrap(), None).unwrap().view
    }

    #[test]
    fn lyrics_that_go_on_the_pill_make_it_dirty_and_page_only_ones_do_not() {
        let with = |lines: serde_json::Value, pill: bool| {
            let j = json!({"shima": "view/1", "rev": 1, "pill": {"relevance": 40, "center": {"type": "text", "text": "t"}},
                "pages": [{"id": "m", "title": "M", "body": [{"type": "now_playing", "title": "t", "playing": true, "lyrics": {"lines": lines, "pill": pill}}]}]});
            parse_view(&serde_json::to_vec(&j).unwrap(), None).unwrap().view
        };
        let (none, some) = (json!([]), json!([{"t_ms": 1000, "text": "una"}]));
        assert!(diff(Some(&with(none.clone(), true)), &with(some.clone(), true)).needs_frame(Visible::Pill), "the pill shows the line now");
        assert!(!diff(Some(&with(none, false)), &with(some, false)).needs_frame(Visible::Pill), "page only");
    }

    #[test]
    fn identical_snapshot_needs_no_frame() {
        let d = diff(Some(&v(1, "50%", "A")), &v(2, "50%", "A"));
        assert!(d.is_empty());
        assert!(!d.needs_frame(Visible::Page("a")));
    }

    #[test]
    fn a_changed_node_dirties_only_its_page() {
        let d = diff(Some(&v(1, "50%", "A")), &v(2, "51%", "A"));
        assert_eq!(d.nodes, BTreeSet::from(["ram".to_owned()]));
        assert!(d.needs_frame(Visible::Page("a")));
        assert!(!d.needs_frame(Visible::Page("b")));
        assert!(!d.needs_frame(Visible::Pill));
    }

    #[test]
    fn a_tab_change_dirties_every_page() {
        let d = diff(Some(&v(1, "50%", "A")), &v(2, "50%", "Renamed"));
        assert!(d.needs_frame(Visible::Page("b")));
    }

    #[test]
    fn older_revisions_are_rejected() {
        let mut slot = ViewSlot::default();
        assert!(slot.apply(v(5, "1", "A"), 0).is_ok());
        assert_eq!(slot.apply(v(5, "2", "A"), 1), Err(Rejected::StaleRev { last: 5 }));
        assert_eq!(slot.received_ms, 0);
    }

    #[test]
    fn reset_accepts_a_restarted_plugin_from_rev_1() {
        let mut slot = ViewSlot::default();
        assert!(slot.apply(v(u64::MAX, "1", "A"), 0).is_ok());
        slot.reset();
        assert!(slot.apply(v(1, "2", "A"), 1).is_ok());
    }
}
