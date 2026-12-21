//! Who owns the closed pill: the claim with the highest relevance (ties: the plugin higher in the
//! user's order, then the earliest claim), with `+N` for the others. Relevance 0 is a fallback
//! claim (the built-in clock): it owns the pill only while no claim above 0 exists and never
//! counts in `+N`. No claim at all = the empty pill.

#[derive(Clone, Debug, PartialEq, Eq)]
struct Claim {
    plugin: String,
    relevance: u8,
    since_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner<'a> {
    /// `None` = the empty pill.
    pub plugin: Option<&'a str>,
    pub others: usize,
}

#[derive(Clone, Debug, Default)]
pub struct PillBoard {
    claims: Vec<Claim>,
    /// The user's plugin order (shima-settings); plugins not in it come after, in claim order.
    order: Vec<String>,
}

impl PillBoard {
    /// Record a plugin's pill relevance from its latest view (`None` = no pill). A plugin keeps
    /// its original claim time while it keeps claiming.
    pub fn set(&mut self, plugin: &str, relevance: Option<u8>, now_ms: i64) {
        match (self.claims.iter_mut().find(|c| c.plugin == plugin), relevance) {
            (Some(c), Some(r)) => c.relevance = r,
            (None, Some(r)) => self.claims.push(Claim { plugin: plugin.to_owned(), relevance: r, since_ms: now_ms }),
            (_, None) => self.claims.retain(|c| c.plugin != plugin),
        }
    }

    pub fn set_order(&mut self, order: &[String]) {
        self.order = order.to_vec();
    }

    pub fn owner(&self) -> Owner<'_> {
        let rank = |p: &str| crate::settings::rank_in(&self.order, p);
        let best = self.claims.iter().min_by_key(|c| (std::cmp::Reverse(c.relevance), rank(&c.plugin), c.since_ms, c.plugin.as_str()));
        let others = self.claims.iter().filter(|c| c.relevance > 0 && Some(c.plugin.as_str()) != best.map(|b| b.plugin.as_str())).count();
        Owner { plugin: best.map(|c| c.plugin.as_str()), others }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highest_relevance_owns_ties_go_to_the_users_order_and_the_fallback_only_owns_alone() {
        let mut b = PillBoard::default();
        assert_eq!(b.owner(), Owner { plugin: None, others: 0 });
        b.set("clock", Some(0), 0);
        assert_eq!(b.owner(), Owner { plugin: Some("clock"), others: 0 });
        b.set("music", Some(40), 10);
        b.set("homelab", Some(40), 20);
        assert_eq!(b.owner(), Owner { plugin: Some("music"), others: 1 }, "the earliest claim, the clock not counted");
        b.set_order(&["homelab".into(), "music".into()]);
        assert_eq!(b.owner(), Owner { plugin: Some("homelab"), others: 1 }, "the user's order first");
        b.set("homelab", None, 40);
        b.set("music", None, 40);
        assert_eq!(b.owner().plugin, Some("clock"));
    }
}
