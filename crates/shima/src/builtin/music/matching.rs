//! Which lyrics belong to what plays: the search terms a media session's title and artist give
//! (YouTube titles and channel names included), and a strict score for LRCLIB's candidates —
//! nothing is better than wrong lyrics. No Unicode tables: full-width ASCII and the ideographic
//! space fold to ASCII, katakana to hiragana for comparing, and everything else compares as is.

use super::model::clean_artist;

/// Tracks longer than this are not music (podcasts, streams, long videos): never looked up.
pub const MAX_MUSIC_S: u32 = 15 * 60;
/// A candidate is shown only from this score up, and only when no other one comes this close.
pub const MIN_SCORE: f32 = 0.85;
const TIE: f32 = 0.02;
/// Durations further apart than this are other recordings.
const MAX_DELTA_S: f64 = 5.0;
/// Characters of a name compared or sent: any page sets SMTC's fields through MediaSession, and
/// the URL and the bigram comparison grow with them.
pub const MAX_NAME_CHARS: usize = 256;
/// Names this short only match whole: "ai" is no part of "kairi".
const MIN_CONTAINED_CHARS: usize = 3;

/// At most [`MAX_NAME_CHARS`] of `s`.
pub fn capped(s: &str) -> String {
    s.chars().take(MAX_NAME_CHARS).collect()
}

/// Versions whose lyrics or timing differ from the original: a candidate must agree with the
/// played track on each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    remix: bool,
    cover: bool,
    instrumental: bool,
    live: bool,
}

/// What a track is searched as.
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    /// The artist's names (the first is sent), from the channel and the title.
    pub artists: Vec<String>,
    /// Title candidates, the first is sent: the cleaned title, then the parts of `A (B)`.
    pub titles: Vec<String>,
    pub album: String,
    pub duration_s: u32,
    flags: Flags,
}

/// One LRCLIB record (`/api/get`) or search result (`/api/v2/search`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Candidate {
    pub id: u64,
    pub track: String,
    pub artist: String,
    pub duration_s: f64,
    pub instrumental: bool,
    pub synced: bool,
}

/// Full-width ASCII and the ideographic space as ASCII, typographic dashes and quotes as plain
/// ones, controls out, whitespace collapsed.
pub fn fold(s: &str) -> String {
    let mapped: String = s
        .chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '\u{3000}' | '\u{00A0}' => ' ',
            '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201C}' | '\u{201D}' => '"',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How two names compare: folded, lowercase, katakana as hiragana, letters and digits only.
pub fn ckey(s: &str) -> String {
    fold(s)
        .to_lowercase()
        .chars()
        .map(|c| if ('\u{30A1}'..='\u{30F6}').contains(&c) { char::from_u32(c as u32 - 0x60).unwrap_or(c) } else { c })
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

/// Words that make a bracketed part noise in a video title.
const NOISE: [&str; 18] =
    ["official", "video", "mv", "pv", "audio", "lyric", "lyrics", "visualizer", "remaster", "remastered", "hd", "4k", "hq", "feat", "ft", "featuring", "ver", "version"];
/// Phrases trimmed from the end of a title when not in brackets, longest first.
const TAIL: [&str; 9] = ["official music video", "official video", "music video", "official audio", "lyric video", "official", "audio", "mv", "pv"];

fn flags_of(s: &str) -> Flags {
    let w = words(s);
    let has = |x: &str| w.iter().any(|y| y == x);
    let lower = s.to_lowercase();
    Flags {
        remix: has("remix") || has("nightcore") || lower.contains("sped up") || has("slowed"),
        cover: has("cover") || s.contains("歌ってみた"),
        instrumental: has("instrumental") || has("inst") || has("karaoke") || lower.contains("off vocal"),
        live: has("live"),
    }
}

/// Without `【…】`, bracketed noise or version tags, a `feat.` part and trailing noise words.
fn strip(t: &str) -> String {
    let mut s = String::new();
    let mut rest = t;
    // 【…】 always goes (an artist tag or a label like MV); (…) / […] when it names a version or noise.
    while let Some(i) = rest.find(['【', '(', '[']) {
        let open = rest[i..].chars().next().unwrap_or('(');
        let close = match open {
            '【' => '】',
            '(' => ')',
            _ => ']',
        };
        let Some(j) = rest[i..].find(close) else { break };
        let inner = &rest[i + open.len_utf8()..i + j];
        let f = flags_of(inner);
        let noisy = open == '【' || words(inner).iter().any(|w| NOISE.contains(&w.as_str())) || f != Flags::default();
        s.push_str(&rest[..i]);
        if !noisy {
            s.push_str(&rest[i..i + j + close.len_utf8()]);
        }
        rest = &rest[i + j + close.len_utf8()..];
    }
    s.push_str(rest);
    // `feat.` up to the end, on a word boundary ("Draft" keeps its "ft").
    let cut = s.split(' ').position(|w| matches!(w.to_lowercase().as_str(), "feat" | "feat." | "ft" | "ft." | "featuring") || w.to_lowercase().starts_with("feat."));
    if let Some(n) = cut {
        s = s.split(' ').take(n).collect::<Vec<_>>().join(" ");
    }
    let mut s = fold(&s);
    while let Some(rest) = TAIL.iter().find_map(|p| without_suffix(&s, p).filter(|r| r.is_empty() || r.ends_with([' ', '-']))) {
        s = rest.trim_end_matches([' ', '-']).to_owned();
    }
    s.trim().to_owned()
}

/// `s` without `suffix` (lowercase) at its end, compared case-insensitively.
fn without_suffix<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let at = s.len().checked_sub(suffix.len()).filter(|&i| s.is_char_boundary(i))?;
    (s[at..].to_lowercase() == suffix).then(|| &s[..at])
}

/// The artist's names from a channel or artist field: the artist as shown ([`clean_artist`]: no
/// `- Topic`), then without `VEVO`, `Official…`, split at `/` (`Artist / Label Official` → both).
pub fn aliases(channel: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in fold(clean_artist(channel)).split('/') {
        let mut p = part.trim();
        for suffix in ["vevo", " official channel", "オフィシャルチャンネル", " official", "オフィシャル"] {
            p = without_suffix(p, suffix).unwrap_or(p);
        }
        let p = strip(p.trim());
        if !p.is_empty() && !out.iter().any(|o| ckey(o) == ckey(&p)) {
            out.push(p);
        }
    }
    out
}

/// Words of a ` - Remastered 2011` / ` - Live` / ` - Radio Edit` suffix (store catalogues name
/// versions so): such a side is the version, never the artist.
const VERSION: [&str; 13] = ["remaster", "remastered", "live", "edit", "radio", "version", "ver", "mono", "stereo", "mix", "acoustic", "demo", "single"];

fn version_suffix(s: &str) -> bool {
    let w = words(s);
    !w.is_empty() && w.iter().all(|x| VERSION.contains(&x.as_str()) || NOISE.contains(&x.as_str()) || x.bytes().all(|b| b.is_ascii_digit()))
}

fn matches_alias(side: &str, aliases: &[String]) -> bool {
    let k = ckey(side);
    !k.is_empty() && aliases.iter().any(|a| ckey(a) == k)
}

/// The search terms of a track, or `None` when it is not looked up (no duration, longer than
/// [`MAX_MUSIC_S`], no title).
pub fn query(title: &str, channel: &str, album: &str, duration_ms: i64) -> Option<Query> {
    let duration_s = u32::try_from(duration_ms.saturating_add(500) / 1000).ok().filter(|&d| d > 0 && d <= MAX_MUSIC_S)?;
    let (title, channel, album) = (capped(title), capped(channel), capped(album));
    let mut artists = aliases(&channel);
    let mut t = fold(&title);
    // A title like `Artist | Label • Series`: the first part.
    if let Some(first) = t.split(['|', '•']).map(str::trim).find(|p| !p.is_empty()) {
        t = first.to_owned();
    }
    let flags = flags_of(&t);
    // 「Title」 / 『Title』 name the song in Japanese video titles.
    let quoted = ['「', '『'].iter().find_map(|&o| {
        let close = if o == '「' { '」' } else { '』' };
        let i = t.find(o)?;
        let j = t[i..].find(close)?;
        Some(t[i + o.len_utf8()..i + j].trim().to_owned()).filter(|q| !q.is_empty())
    });
    let mut main = strip(&t.replace(['「', '」', '『', '』'], " "));
    // `A - B`: a version suffix or the side that names the artist is not the title; otherwise
    // `Artist - Title`.
    if let Some((a, b)) = main.split_once(" - ").map(|(a, b)| (a.trim().to_owned(), b.trim().to_owned())) {
        main = if version_suffix(&b) || (matches_alias(&b, &artists) && !matches_alias(&a, &artists)) {
            a
        } else {
            if !matches_alias(&a, &artists) {
                artists.extend(aliases(&a));
            }
            b
        };
    }
    let mut titles: Vec<String> = Vec::new();
    let mut add = |s: &str| {
        let s = s.trim();
        if !s.is_empty() && !titles.iter().any(|x| ckey(x) == ckey(s)) {
            titles.push(s.to_owned());
        }
    };
    if let Some(q) = &quoted {
        add(&strip(q));
    }
    if let Some((before, after)) = main.split_once('(') {
        add(before);
        add(after.split(')').next().unwrap_or_default());
    }
    add(&main);
    if titles.is_empty() || artists.is_empty() {
        return None;
    }
    Some(Query { artists, titles, album: fold(&album), duration_s, flags })
}

impl Query {
    /// The track's key for the cache and the per-song settings: artist, title and the duration
    /// in 2 s steps (the same song from another upload of the same length shares it).
    pub fn key(&self) -> String {
        self.key_at(self.duration_s / 2)
    }

    /// [`Self::key`], then the keys of the neighbouring steps: a length read as 249.4 s and as
    /// 249.6 s rounds into two steps, and both are the same song.
    pub fn keys(&self) -> Vec<String> {
        let step = self.duration_s / 2;
        [Some(step), step.checked_sub(1), Some(step + 1)].into_iter().flatten().map(|s| self.key_at(s)).collect()
    }

    fn key_at(&self, step: u32) -> String {
        format!("{}|{}|{}", ckey(&self.artists[0]), ckey(&self.titles[0]), step)
    }

    /// Whether a local file `<Artist> - <Title>.lrc` (its name without the extension) is this track.
    pub fn names_file(&self, stem: &str) -> bool {
        let Some((a, t)) = fold(stem).split_once(" - ").map(|(a, t)| (a.to_owned(), t.to_owned())) else { return false };
        matches_alias(&a, &self.artists) && self.titles.iter().any(|x| ckey(x) == ckey(&strip(&t)))
    }
}

/// Dice coefficient of the character bigrams of two compare keys (1 when equal, 0 when either
/// is empty: a missing or symbols-only name matches nothing).
fn similar(a: &str, b: &str) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let pairs = |s: &str| s.chars().collect::<Vec<_>>().windows(2).map(|w| (w[0], w[1])).collect::<Vec<_>>();
    let (pa, mut pb) = (pairs(a), pairs(b));
    if pa.is_empty() || pb.is_empty() {
        return 0.0;
    }
    let total = pa.len() + pb.len();
    let mut common = 0;
    for p in pa {
        if let Some(i) = pb.iter().position(|q| *q == p) {
            pb.swap_remove(i);
            common += 1;
        }
    }
    2.0 * common as f32 / total as f32
}

/// How sure we are that `c` is the played track (0-1), or `None` when it can't be: another
/// recording (duration), a version the track isn't (remix, cover, instrumental, live) or no
/// synced lyrics.
pub fn score(q: &Query, c: &Candidate) -> Option<f32> {
    let delta = (c.duration_s - f64::from(q.duration_s)).abs();
    if c.instrumental || !c.synced || delta > MAX_DELTA_S || flags_of(&c.track) != q.flags {
        return None;
    }
    let track = ckey(&strip(&c.track));
    let title = q.titles.iter().map(|t| similar(&ckey(t), &track)).fold(0.0, f32::max);
    let artist_key = ckey(&c.artist);
    let contains = |a: &str| a.chars().count().min(artist_key.chars().count()) >= MIN_CONTAINED_CHARS && (artist_key.contains(a) || a.contains(artist_key.as_str()));
    let artist = q.artists.iter().map(|a| ckey(a)).map(|a| if contains(&a) { 1.0 } else { similar(&a, &artist_key) }).fold(0.0, f32::max);
    let duration = if delta <= 2.0 { 1.0 } else { 1.0 - (delta - 2.0) as f32 / 6.0 };
    Some(0.55 * title + 0.30 * artist + 0.15 * duration)
}

/// The search's verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    One(u64),
    None,
    /// Two different songs score alike: show nothing.
    Ambiguous,
}

/// The candidate to show: the best from [`MIN_SCORE`] up, unless another song scores within a
/// hair of it (copies of the same song — same title, artist and length — are not a tie: the
/// closest length, then the oldest id wins). `blocked` ids (marked wrong by the user) never count.
pub fn pick(q: &Query, list: &[Candidate], blocked: &[u64]) -> Pick {
    let scored: Vec<(f32, &Candidate)> =
        list.iter().filter(|c| !blocked.contains(&c.id)).filter_map(|c| score(q, c).filter(|&s| s >= MIN_SCORE).map(|s| (s, c))).collect();
    let delta = |c: &Candidate| (c.duration_s - f64::from(q.duration_s)).abs();
    // The best: highest score, then closest length, then lowest id (a scan: a sort costs more code).
    let Some(&(best, top)) = scored.iter().max_by(|a, b| a.0.total_cmp(&b.0).then(delta(b.1).total_cmp(&delta(a.1))).then(b.1.id.cmp(&a.1.id))) else {
        return Pick::None;
    };
    let same_song =
        |c: &Candidate| ckey(&strip(&c.track)) == ckey(&strip(&top.track)) && ckey(&c.artist) == ckey(&top.artist) && (c.duration_s - top.duration_s).abs() <= 1.0;
    if scored.iter().any(|&(s, c)| c.id != top.id && best - s < TIE && !same_song(c)) {
        return Pick::Ambiguous;
    }
    Pick::One(top.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every name here is made up.
    fn q(title: &str, channel: &str, secs: i64) -> Query {
        query(title, channel, "", secs * 1000).unwrap()
    }

    #[test]
    fn video_titles_and_channels_become_search_terms() {
        let x = q("【Hoshizora】 Glass（硝子） (Official Music Video)", "Hoshizora", 190);
        assert_eq!((x.artists.as_slice(), x.titles.as_slice()), (&["Hoshizora".to_owned()][..], &["Glass".to_owned(), "硝子".into(), "Glass(硝子)".into()][..]));
        let x = q("ミナモ - 硝子の街 (Music Video)", "ミナモ / k-ori Official", 247);
        assert_eq!((x.artists, x.titles), (vec!["ミナモ".to_owned(), "k-ori".into()], vec!["硝子の街".to_owned()]));
        // Title - Artist order, resolved by the channel.
        assert_eq!(q("PAKARA - neko (Official Music Video)", "neko Official Channel", 132).titles, ["PAKARA"]);
        // feat. on a word boundary, a trailing MV, a Topic channel, full-width text.
        let x = q("Velvet Comet - Lucky Day ft. Someone Else", "Velvet Comet - Topic", 248);
        assert_eq!((x.artists[0].as_str(), x.titles[0].as_str()), ("Velvet Comet", "Lucky Day"));
        assert_eq!(q("ｍｅａｎｉｎｇ　ｗｏｒｄｓ (feat.Rin) MV", "Kawamo", 184).titles, ["meaning words"]);
        assert_eq!(q("Neon「ほしぞら」 Official Music Video", "Ayame / Neon", 213).titles[0], "ほしぞら");
        // `|` and `•` end the title.
        assert_eq!(q("Wing Song | Series OST • Lyric Video", "Composer", 200).titles, ["Wing Song"]);
        // Not music: no duration, longer than 15 min.
        assert!(query("Podcast", "Show", "", 0).is_none() && query("Mix", "DJ", "", 3_600_000).is_none());
        assert_eq!(q("Glass", "Hoshizora", 190).key(), q("【Hoshizora】Glass (MV)", "Hoshizora - Topic", 191).key(), "same song, same key");
        assert!(q("Glass", "Hoshizora", 190).names_file("ＨＯＳＨＩＺＯＲＡ - Glass (MV)"));
        assert!(!q("Glass", "Hoshizora", 190).names_file("Other - Glass"));
    }

    #[test]
    fn a_store_style_version_suffix_is_the_version_not_the_artist() {
        for t in ["Lucky Day - Remastered 2011", "Lucky Day - 2011 Remaster", "Lucky Day - Radio Edit", "Lucky Day - Single Version"] {
            let x = q(t, "Velvet Comet", 248);
            assert_eq!((x.artists.as_slice(), x.titles.as_slice(), x.flags), (&["Velvet Comet".to_owned()][..], &["Lucky Day".to_owned()][..], Flags::default()), "{t}");
        }
        let live = q("Lucky Day - Live", "Velvet Comet", 248);
        assert_eq!((live.titles[0].as_str(), live.flags.live), ("Lucky Day", true));
        assert!(score(&live, &cand(1, "Lucky Day", "Velvet Comet", 248.0)).is_none(), "the studio take is another version");
        // Still `Artist - Title` when the right side is a title.
        assert_eq!(q("Velvet Comet - Lucky Day", "Some Label", 248).titles, ["Lucky Day"]);
    }

    #[test]
    fn the_same_song_keys_alike_across_a_2_s_step_and_long_fields_are_capped() {
        let (a, b) = (query("Glass", "Hoshizora", "", 249_400).unwrap(), query("Glass", "Hoshizora", "", 249_600).unwrap());
        assert_ne!(a.key(), b.key(), "two steps");
        assert!(a.keys().contains(&b.key()) && b.keys().contains(&a.key()) && a.keys()[0] == a.key());
        assert_eq!(query("Glass", "Hoshizora", "", 1_000).unwrap().keys().len(), 2, "no step below 0");
        let long = "x".repeat(10_000);
        let x = query(&long, &long, &long, 200_000).unwrap();
        assert!([&x.titles[0], &x.artists[0], &x.album].iter().all(|s| s.chars().count() <= MAX_NAME_CHARS));
    }

    fn cand(id: u64, track: &str, artist: &str, secs: f64) -> Candidate {
        Candidate { id, track: track.into(), artist: artist.into(), duration_s: secs, instrumental: false, synced: true }
    }

    #[test]
    fn only_a_clear_winner_is_picked() {
        let x = q("Lucky Day (Official Audio)", "Velvet Comet", 248);
        assert_eq!(pick(&x, &[cand(1, "Lucky Day (feat. Someone)", "Velvet Comet", 248.0)], &[]), Pick::One(1));
        assert!(score(&x, &cand(1, "Lucky Day", "Velvet Comet", 253.5)).is_none(), "5.5 s off: another recording");
        assert!(score(&x, &cand(1, "Lucky Day (Remix)", "Velvet Comet", 248.0)).is_none(), "a remix the track is not");
        assert!(score(&x, &Candidate { synced: false, ..cand(1, "Lucky Day", "Velvet Comet", 248.0) }).is_none(), "plain lyrics only");
        assert_eq!(pick(&x, &[cand(1, "Lucky Day", "Somebody Else", 248.0)], &[]), Pick::None, "another artist");
        // A missing or symbols-only artist matches nobody; a 2-letter name is no part of a longer one.
        assert_eq!(pick(&x, &[cand(1, "Lucky Day", "", 248.0)], &[]), Pick::None);
        assert_eq!(pick(&x, &[cand(1, "Lucky Day", "!!!", 248.0)], &[]), Pick::None);
        assert_eq!(pick(&q("Lucky Day", "Ai", 248), &[cand(1, "Lucky Day", "Kairi", 248.0)], &[]), Pick::None);
        // Copies of one song: the closest length wins, no tie.
        let copies = [cand(7, "Lucky Day", "Velvet Comet", 249.0), cand(3, "Lucky Day", "Velvet Comet", 248.0)];
        assert_eq!(pick(&x, &copies, &[]), Pick::One(3));
        assert_eq!(pick(&x, &copies, &[3]), Pick::One(7), "a blocked id never counts");
        // Two different songs alike: nothing.
        let y = q("Rain", "Kumo", 200);
        assert_eq!(pick(&y, &[cand(1, "Rain", "Kumo", 200.0), cand(2, "Rain", "Kumo feat. Ame", 201.0)], &[]), Pick::Ambiguous);
    }
}
