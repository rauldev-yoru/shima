//! LRC lyrics (`[mm:ss.xx]text`): what LRCLIB's `syncedLyrics` and local `.lrc` files hold. A line
//! may carry several timestamps (a repeated chorus), `[offset:±ms]` shifts every line (positive =
//! earlier), word-level `<mm:ss.xx>` tags are dropped (no karaoke in v1) and other tags
//! (`[ar:…]`, `[ti:…]`) ignored. Texts lose control characters and are cut to the view's cap.

use shima_core::validate::MAX_LYRIC_TEXT_BYTES;
use shima_core::view::LyricLine;

/// Lines kept from one file (the view windows them, see `super::view`).
pub const MAX_LINES: usize = 2_000;
/// A line's text looked at: far more than the cap it is cut to, and a bound on the scan for word
/// tags (each `<` that opens none searches to the next `>`).
const MAX_SCAN_BYTES: usize = 4 * 1024;
/// `[offset:]` beyond a day is nonsense: kept within it so no arithmetic on it can overflow.
const MAX_OFFSET_MS: i64 = 86_400_000;

/// `mm:ss`, `mm:ss.x`, `mm:ss.xx`, `mm:ss.xxx` (also `:` before the fraction) as ms.
fn stamp(s: &str) -> Option<i64> {
    let (m, rest) = s.split_once(':')?;
    let (sec, frac) = match rest.split_once(['.', ':']) {
        Some((a, b)) => (a, b),
        None => (rest, ""),
    };
    let digits = |x: &str| !x.is_empty() && x.len() <= 3 && x.bytes().all(|b| b.is_ascii_digit());
    if !digits(m) || !digits(sec) || !(frac.is_empty() || digits(frac)) {
        return None;
    }
    let frac_ms = match frac.len() {
        0 => 0,
        1 => frac.parse::<i64>().ok()? * 100,
        2 => frac.parse::<i64>().ok()? * 10,
        _ => frac.parse::<i64>().ok()?,
    };
    Some(m.parse::<i64>().ok()? * 60_000 + sec.parse::<i64>().ok()? * 1_000 + frac_ms)
}

/// At most [`MAX_LYRIC_TEXT_BYTES`] of `s` without control characters or word-level tags.
fn clean(s: &str) -> String {
    let mut out = String::new();
    let mut rest = &s[..floor_char_boundary(s, MAX_SCAN_BYTES)];
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        match rest[i..].find('>').filter(|&j| stamp(&rest[i + 1..i + j]).is_some()) {
            Some(j) => rest = &rest[i + j + 1..],
            None => {
                out.push('<');
                rest = &rest[i + 1..];
            }
        }
    }
    out.push_str(rest);
    let mut text: String = out.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).collect();
    text.truncate(floor_char_boundary(&text, MAX_LYRIC_TEXT_BYTES));
    text
}

/// The largest char boundary of `s` at or below `max`.
fn floor_char_boundary(s: &str, max: usize) -> usize {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// The timed lines of an LRC text, sorted (stable: lines of one timestamp keep their order).
pub fn parse(lrc: &str) -> Vec<LyricLine> {
    let mut offset = 0i64;
    let mut timed: Vec<(i64, String)> = Vec::new();
    for raw in lrc.lines() {
        let mut rest = raw.trim_start_matches('\u{feff}').trim();
        let mut stamps = Vec::new();
        while let Some(tag) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            match stamp(tag.0) {
                Some(t) => stamps.push(t),
                None => {
                    if let Some(v) = tag.0.strip_prefix("offset:") {
                        offset = v.trim().parse::<i64>().unwrap_or(0).clamp(-MAX_OFFSET_MS, MAX_OFFSET_MS);
                    }
                }
            }
            rest = tag.1;
        }
        let text = clean(rest);
        for t in stamps {
            if timed.len() < MAX_LINES {
                timed.push((t, text.clone()));
            }
        }
    }
    timed.sort_by_key(|(t, _)| *t);
    timed.into_iter().map(|(t, text)| LyricLine { t_ms: t.saturating_sub(offset).clamp(0, i64::from(u32::MAX)) as u32, text }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_repeat_lines_offset_shifts_them_and_word_tags_and_other_tags_go() {
        let lrc = "\u{feff}[ar:Fixture]\n[ti:Shima Test]\n[offset:+500]\n[00:12.30][01:02.3]Coro <00:12.50>de <00:13.00>prueba\n[00:05.123] Primera\tlínea \n[00:30]\nno timestamp\n[xx:yy]ignored\n";
        let l = parse(lrc);
        let got: Vec<(u32, &str)> = l.iter().map(|x| (x.t_ms, x.text.as_str())).collect();
        assert_eq!(got, [(4_623, "Primera línea"), (11_800, "Coro de prueba"), (29_500, ""), (61_800, "Coro de prueba")]);
        assert!(parse("[00:00.00]x\u{7}y").iter().all(|x| x.text == "xy"));
        assert_eq!(parse("[00:00.00]a <b>b</b>")[0].text, "a <b>b</b>", "only timestamps count as word tags");
        let long = format!("[00:01.00]{}", "長".repeat(100));
        assert!(parse(&long)[0].text.len() <= MAX_LYRIC_TEXT_BYTES);
        assert!(parse("plain lyrics\nwithout stamps").is_empty(), "plain text is never taken for synced");
    }

    #[test]
    fn hostile_input_is_bounded_and_never_overflows() {
        // At most a day either way: no overflow (a panic in debug builds, a wrap in release).
        assert_eq!(parse("[offset:-9223372036854775808]\n[00:01.00]a")[0].t_ms, 86_401_000);
        assert_eq!(parse("[offset:9223372036854775807]\n[00:01.00]a")[0].t_ms, 0);
        // A long line of '<' is scanned only up to its first KiBs, and still cut to the cap.
        let text = parse(&format!("[00:01.00]{}", "<".repeat(512 * 1024)))[0].text.clone();
        assert_eq!(text.len(), MAX_LYRIC_TEXT_BYTES);
        let cut = format!("[00:01.00]{}", "あ".repeat(2_000));
        assert!(parse(&cut)[0].text.chars().all(|c| c == 'あ'), "cut at a char boundary");
    }
}
