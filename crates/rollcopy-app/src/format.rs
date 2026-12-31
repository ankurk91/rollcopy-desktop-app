//! Text the views share: sizes, counts, video lengths and capture dates.

/// Capture date and time as shown everywhere, e.g. "5 Mar 2026 14:30".
pub(crate) const TAKEN: &str = "%-d %b %Y %H:%M";

/// "23.6 MB", "661 KB", "2.50 GB" (decimal units, like file managers).
pub(crate) fn human_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.2} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else {
        format!("{:.0} KB", (b / 1e3).max(1.))
    }
}

/// "1 item", "3 items".
pub(crate) fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// A video's length, "0:12", "14:05".
pub(crate) fn clock(secs: f64) -> String {
    format!("{}:{:02}", secs as u64 / 60, secs as u64 % 60)
}

#[cfg(test)]
mod tests {
    use super::{clock, human_size, plural};

    #[test]
    fn sizes() {
        assert_eq!(human_size(23_600_000), "23.6 MB");
        assert_eq!(human_size(661_115), "661 KB");
        assert_eq!(human_size(12), "1 KB");
        assert_eq!(human_size(2_500_000_000), "2.50 GB");
    }

    #[test]
    fn counts_and_lengths() {
        assert_eq!(plural(1, "item"), "1 item");
        assert_eq!(plural(0, "photo"), "0 photos");
        assert_eq!(clock(12.4), "0:12");
        assert_eq!(clock(845.0), "14:05");
    }
}
