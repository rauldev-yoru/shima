//! Who owns the closed pill: the claim with the highest relevance (ties: the earliest claim),
//! with `+N` for the others. No claim (relevance 0 counts as none) = the clock.

#[derive(Clone, Debug, PartialEq, Eq)]
struct Claim {
    plugin: String,
    relevance: u8,
    since_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner<'a> {
    /// `None` = show the clock.
    pub plugin: Option<&'a str>,
    pub others: usize,
}

#[derive(Clone, Debug, Default)]
pub struct PillBoard {
    claims: Vec<Claim>,
}

impl PillBoard {
    /// Record a plugin's pill relevance from its latest view (`None`/0 = no pill). A plugin
    /// keeps its original claim time while it keeps claiming.
    pub fn set(&mut self, plugin: &str, relevance: Option<u8>, now_ms: i64) {
        match (self.claims.iter_mut().find(|c| c.plugin == plugin), relevance.filter(|&r| r > 0)) {
            (Some(c), Some(r)) => c.relevance = r,
            (None, Some(r)) => self.claims.push(Claim { plugin: plugin.to_owned(), relevance: r, since_ms: now_ms }),
            (_, None) => self.claims.retain(|c| c.plugin != plugin),
        }
    }

    pub fn owner(&self) -> Owner<'_> {
        let best = self.claims.iter().min_by_key(|c| (std::cmp::Reverse(c.relevance), c.since_ms, c.plugin.as_str()));
        Owner { plugin: best.map(|c| c.plugin.as_str()), others: self.claims.len().saturating_sub(1) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highest_relevance_owns_ties_go_to_the_earliest() {
        let mut b = PillBoard::default();
        assert_eq!(b.owner(), Owner { plugin: None, others: 0 });
        b.set("music", Some(40), 0);
        b.set("homelab", Some(40), 10);
        assert_eq!(b.owner(), Owner { plugin: Some("music"), others: 1 });
        b.set("homelab", Some(70), 20);
        b.set("clock-ish", Some(0), 30);
        assert_eq!(b.owner(), Owner { plugin: Some("homelab"), others: 1 });
        b.set("homelab", None, 40);
        b.set("music", None, 40);
        assert_eq!(b.owner().plugin, None);
    }
}
