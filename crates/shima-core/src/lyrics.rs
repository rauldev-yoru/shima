//! Synced lyrics as the host shows them (`now_playing.lyrics`): which line is being sung at a
//! playback position and when that changes next, so the island draws once per line change and
//! never in between (the position comes from the same clock that moves the progress bar).

use crate::view::{Kind, LyricLine, Lyrics, NowPlaying, View};

/// A line stays the one being sung at most this long when the next one starts later: past it the
/// pill shows the plugin's own `center` again (an instrumental part).
pub const GAP_MS: i64 = 8_000;

/// Where a position falls in the lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cue {
    /// The last line started at or before the position (`None` before the first one).
    pub index: Option<usize>,
    /// That line is being sung: it has text and started less than [`GAP_MS`] ago.
    pub singing: bool,
    /// The position (ms) at which `index` or `singing` changes next; `None` = never again.
    pub next_ms: Option<i64>,
}

/// The cue of `media_ms` (playback position plus the lyrics' offset) in `lines`, sorted by time.
pub fn cue(lines: &[LyricLine], media_ms: i64) -> Cue {
    let n = lines.partition_point(|l| i64::from(l.t_ms) <= media_ms);
    let next_start = lines.get(n).map(|l| i64::from(l.t_ms));
    let Some(i) = n.checked_sub(1) else { return Cue { index: None, singing: false, next_ms: next_start } };
    let gap_at = i64::from(lines[i].t_ms) + GAP_MS;
    let singing = !lines[i].text.trim().is_empty() && media_ms < gap_at;
    let gap = (singing && next_start.is_none_or(|s| gap_at < s)).then_some(gap_at);
    Cue { index: Some(i), singing, next_ms: [next_start, gap].into_iter().flatten().min() }
}

/// The nearest line with text before (`back`) or after `from` (exclusive).
pub fn sung_near(lines: &[LyricLine], from: Option<usize>, back: bool) -> Option<&str> {
    fn text(l: &LyricLine) -> Option<&str> {
        Some(l.text.trim()).filter(|t| !t.is_empty())
    }
    match (from, back) {
        (None, true) => None,
        (None, false) => lines.iter().find_map(text),
        (Some(i), true) => lines[..i.min(lines.len())].iter().rev().find_map(text),
        (Some(i), false) => lines.get(i + 1..).and_then(|r| r.iter().find_map(text)),
    }
}

/// The `now_playing` whose lyrics go on `v`'s pill: the first one of its pages that asks for it
/// (`lyrics.pill`), playing or not (the layout shows its line only while playing).
pub fn pill_source(v: &View) -> Option<(&NowPlaying, &Lyrics)> {
    v.pages.iter().flat_map(|p| &p.body).find_map(|n| match &n.kind {
        Kind::NowPlaying(np) => np.lyrics.as_ref().filter(|l| l.pill).map(|l| (np, l)),
        _ => None,
    })
}

/// Japanese kana in `s`. The renderer marks such text `ja-JP`: Windows' font fallback picks the
/// font for Han characters by the text's locale, and with any other locale they may take Chinese
/// glyph forms.
pub fn has_kana(s: &str) -> bool {
    s.chars().any(|c| matches!(c, '\u{3041}'..='\u{309F}' | '\u{30A1}'..='\u{30FA}' | '\u{30FC}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9F}'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(spec: &[(u32, &str)]) -> Vec<LyricLine> {
        spec.iter().map(|&(t_ms, text)| LyricLine { t_ms, text: text.into() }).collect()
    }

    #[test]
    fn the_cue_changes_at_each_line_and_an_instrumental_gap_or_empty_line_is_no_line() {
        let l = lines(&[(5_000, "uno"), (7_000, "dos"), (30_000, ""), (32_000, "tres")]);
        assert_eq!(cue(&l, 0), Cue { index: None, singing: false, next_ms: Some(5_000) }, "before the first line");
        assert_eq!(cue(&l, 5_000), Cue { index: Some(0), singing: true, next_ms: Some(7_000) });
        // "dos" is followed by 23 s of music: sung for GAP_MS, then a gap until the next line.
        assert_eq!(cue(&l, 8_000), Cue { index: Some(1), singing: true, next_ms: Some(7_000 + GAP_MS) });
        assert_eq!(cue(&l, 7_000 + GAP_MS), Cue { index: Some(1), singing: false, next_ms: Some(30_000) });
        assert_eq!(cue(&l, 31_000), Cue { index: Some(2), singing: false, next_ms: Some(32_000) }, "an empty line marks a gap");
        assert_eq!(cue(&l, 39_000), Cue { index: Some(3), singing: true, next_ms: Some(32_000 + GAP_MS) }, "the last line ends too");
        assert_eq!(cue(&l, 50_000).next_ms, None);
        assert_eq!((sung_near(&l, Some(3), true), sung_near(&l, Some(1), false), sung_near(&l, None, false)), (Some("dos"), Some("tres"), Some("uno")));
    }

    #[test]
    fn kana_marks_japanese_but_han_or_hangul_alone_does_not() {
        assert!(has_kana("星の坂道") && has_kana("ｶﾀｶﾅ") && has_kana("ラーメン"));
        assert!(!has_kana("星空") && !has_kana("한국어") && !has_kana("plain ・ text"));
    }
}
