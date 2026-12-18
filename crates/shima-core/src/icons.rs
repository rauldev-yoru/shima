//! Segoe Fluent Icons by name. The font ships with Windows 11 and is never bundled; plugins name
//! a glyph from this allowlist and unknown names render as `Puzzle`. Codepoints from
//! https://learn.microsoft.com/windows/apps/design/iconography/segoe-fluent-icons-font

pub const FALLBACK: u32 = 0xEA86; // Puzzle

/// Sorted by name (binary search).
const GLYPHS: [(&str, u32); 99] = [
    ("Accept", 0xE8FB),
    ("Add", 0xE710),
    ("Agents", 0xF54C),
    ("AlertUrgent", 0xF6C5),
    ("Back", 0xE72B),
    ("Battery10", 0xE83F),
    ("Blocked", 0xE733),
    ("Bluetooth", 0xE702),
    ("Brightness", 0xE706),
    ("Bug", 0xEBE8),
    ("CPU", 0xEEA1),
    ("Calendar", 0xE787),
    ("Camera", 0xE722),
    ("Cancel", 0xE711),
    ("CheckMark", 0xE73E),
    ("ChevronDown", 0xE70D),
    ("ChevronLeft", 0xE76B),
    ("ChevronRight", 0xE76C),
    ("ChevronUp", 0xE70E),
    ("Clock", 0xE917),
    ("Cloud", 0xE753),
    ("Code", 0xE943),
    ("CommandPrompt", 0xE756),
    ("Completed", 0xE930),
    ("Contact", 0xE77B),
    ("Copy", 0xE8C8),
    ("Delete", 0xE74D),
    ("Diagnostic", 0xE9D9),
    ("Document", 0xE8A5),
    ("Download", 0xE896),
    ("Edit", 0xE70F),
    ("Error", 0xE783),
    ("ErrorBadge", 0xEA39),
    ("FavoriteStar", 0xE734),
    ("Filter", 0xE71C),
    ("Flag", 0xE7C1),
    ("Folder", 0xE8B7),
    ("Forward", 0xE72A),
    ("Game", 0xE7FC),
    ("Globe", 0xE774),
    ("HardDrive", 0xEDA2),
    ("Headphone", 0xE7F6),
    ("Health", 0xE95E),
    ("Heart", 0xEB51),
    ("History", 0xE81C),
    ("Home", 0xE80F),
    ("Important", 0xE8C9),
    ("Info", 0xE946),
    ("InfoSolid", 0xF167),
    ("Lightbulb", 0xEA80),
    ("Link", 0xE71B),
    ("Lock", 0xE72E),
    ("Mail", 0xE715),
    ("Megaphone", 0xE789),
    ("Message", 0xE8BD),
    ("Microphone", 0xE720),
    ("More", 0xE712),
    ("MusicAlbum", 0xE93C),
    ("MusicNote", 0xEC4F),
    ("Mute", 0xE74F),
    ("Network", 0xE968),
    ("Next", 0xE893),
    ("OpenInNewWindow", 0xE8A7),
    ("Package", 0xE7B8),
    ("Pause", 0xE769),
    ("People", 0xE716),
    ("Phone", 0xE717),
    ("Photo", 0xE91B),
    ("Pin", 0xE718),
    ("Play", 0xE768),
    ("PowerButton", 0xE7E8),
    ("Previous", 0xE892),
    ("Processing", 0xE9F5),
    ("Puzzle", 0xEA86),
    ("QuietHours", 0xE708),
    ("Refresh", 0xE72C),
    ("Remove", 0xE738),
    ("Ringer", 0xEA8F),
    ("Robot", 0xE99A),
    ("Save", 0xE74E),
    ("Search", 0xE721),
    ("Send", 0xE724),
    ("Settings", 0xE713),
    ("Share", 0xE72D),
    ("Shield", 0xEA18),
    ("StatusCircleBlock", 0xF140),
    ("StatusCircleCheckmark", 0xF13E),
    ("StatusCircleErrorX", 0xF13D),
    ("StatusCircleExclamation", 0xF13C),
    ("StatusCircleInfo", 0xF13F),
    ("Stopwatch", 0xE916),
    ("Sync", 0xE895),
    ("Unlock", 0xE785),
    ("Upload", 0xE898),
    ("Video", 0xE714),
    ("Volume", 0xE767),
    ("Warning", 0xE7BA),
    ("WarningSolid", 0xF736),
    ("Wifi", 0xE701),
];

pub fn codepoint(name: &str) -> Option<u32> {
    GLYPHS.binary_search_by(|(n, _)| n.cmp(&name)).ok().map(|i| GLYPHS[i].1)
}

/// Codepoint to draw for `name` (unknown names fall back to `Puzzle`).
pub fn resolve(name: &str) -> u32 {
    codepoint(name).unwrap_or(FALLBACK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_sorted_and_unknown_falls_back() {
        assert!(GLYPHS.windows(2).all(|w| w[0].0 < w[1].0), "sorted, unique");
        assert_eq!(resolve("Warning"), 0xE7BA);
        assert_eq!(resolve("NoSuchGlyph"), FALLBACK);
    }
}
