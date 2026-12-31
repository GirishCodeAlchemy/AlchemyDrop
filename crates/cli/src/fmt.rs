//! Small text formatting helpers shared by the terminal front-ends.

use std::time::Duration;

/// Decimal size, e.g. `125 MB`, `1.2 GB`.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    #[allow(clippy::cast_precision_loss)]
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 || value >= 10.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Speed, e.g. `85.4 MB/s`.
pub fn rate(bps: u64) -> String {
    format!("{}/s", bytes(bps))
}

/// Length of time, e.g. `45s`, `12m 05s`, `1h 59m`, `2d 3h`.
pub fn span(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m {:02}s", s / 60, s % 60),
        3600..=172_799 => format!("{}h {:02}m", s / 3600, (s % 3600) / 60),
        _ => format!("{}d {}h", s / 86_400, (s % 86_400) / 3600),
    }
}

/// Remaining time of a transfer, e.g. `ETA 4s`.
pub fn eta(sent: u64, total: Option<u64>, rate_bps: u64) -> String {
    match (total, rate_bps) {
        (Some(total), r) if r > 0 && total > sent => {
            format!(
                "ETA {}",
                span(Duration::from_secs((total - sent).div_ceil(r)))
            )
        }
        _ => "ETA —".to_string(),
    }
}

/// `UTC` clock time `HH:MM:SS` of a Unix timestamp in milliseconds.
pub fn clock(ms: i64) -> String {
    let c = alchemydrop_core::util::civil_utc(ms.div_euclid(1000));
    format!("{:02}:{:02}:{:02}", c.hour, c.minute, c.second)
}

/// Text progress bar of `width` cells.
pub fn bar(sent: u64, total: Option<u64>, width: usize) -> String {
    let Some(total) = total.filter(|t| *t > 0) else {
        return "░".repeat(width);
    };
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let filled = (((sent.min(total) as f64) / (total as f64)) * width as f64).round() as usize;
    format!(
        "{}{}",
        "█".repeat(filled.min(width)),
        "░".repeat(width - filled.min(width))
    )
}

/// Percent done, or `—` when the total is unknown.
pub fn percent(sent: u64, total: Option<u64>) -> String {
    match total.filter(|t| *t > 0) {
        Some(t) => format!("{:>3}%", (sent.min(t) * 100) / t),
        None => "  —".to_string(),
    }
}

/// Truncates to `max` characters with an ellipsis.
pub fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn sizes_speeds_and_spans() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(1_500), "1.5 KB");
        assert_eq!(bytes(680_000_000), "680 MB");
        assert_eq!(bytes(1_000_000_000), "1.0 GB");
        assert_eq!(rate(85_400_000), "85 MB/s");
        assert_eq!(span(Duration::from_secs(4)), "4s");
        assert_eq!(span(Duration::from_secs(125)), "2m 05s");
        assert_eq!(span(Duration::from_mins(119)), "1h 59m");
        assert_eq!(span(Duration::from_secs(200_000)), "2d 7h");
        assert_eq!(eta(680, Some(1000), 80), "ETA 4s");
        assert_eq!(eta(0, None, 80), "ETA —");
        assert_eq!(eta(10, Some(100), 0), "ETA —");
    }

    #[test]
    fn bars_and_clipping() {
        assert_eq!(bar(50, Some(100), 10), "█████░░░░░");
        assert_eq!(bar(0, None, 4), "░░░░");
        assert_eq!(bar(200, Some(100), 4), "████");
        assert_eq!(percent(25, Some(100)), " 25%");
        assert_eq!(clip("abcdef", 4), "abc…");
        assert_eq!(clip("abc", 4), "abc");
        assert_eq!(clock(3_723_000), "01:02:03");
    }
}
