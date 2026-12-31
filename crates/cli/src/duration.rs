//! Parsing of human durations such as `30m`, `2h`, `1d`, `1h30m`.

use std::time::Duration;

/// Longest accepted duration (a share that lives longer should not use `--expire`).
const MAX: Duration = Duration::from_hours(365 * 24);

/// Parses `<n><unit>` groups (`s`, `m`, `h`, `d`); a bare number means seconds.
///
/// # Errors
/// A human-readable message when the text is empty, malformed, zero, or longer
/// than 365 days.
pub fn parse(text: &str) -> Result<Duration, String> {
    let text = text.trim().to_ascii_lowercase();
    if text.is_empty() {
        return Err("empty duration".into());
    }
    let mut total: u64 = 0;
    let mut digits = String::new();
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
            continue;
        }
        let mult: u64 = match ch {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            _ => {
                return Err(format!(
                    "invalid duration '{text}': unexpected '{ch}' (use e.g. 30m, 2h, 1d)"
                ))
            }
        };
        let n: u64 = digits
            .parse()
            .map_err(|_| format!("invalid duration '{text}': missing number before '{ch}'"))?;
        digits.clear();
        total = n
            .checked_mul(mult)
            .and_then(|v| total.checked_add(v))
            .ok_or_else(|| format!("duration '{text}' is too large"))?;
    }
    if !digits.is_empty() {
        let n: u64 = digits
            .parse()
            .map_err(|_| format!("duration '{text}' is too large"))?;
        total = total
            .checked_add(n)
            .ok_or_else(|| format!("duration '{text}' is too large"))?;
    }
    let d = Duration::from_secs(total);
    if d.is_zero() {
        return Err("duration must be greater than zero".into());
    }
    if d > MAX {
        return Err("duration must be at most 365d".into());
    }
    Ok(d)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::duration_suboptimal_units)]
mod tests {
    use super::*;

    #[test]
    fn valid() {
        assert_eq!(parse("30m").unwrap(), Duration::from_secs(1800));
        assert_eq!(parse("2h").unwrap(), Duration::from_secs(7200));
        assert_eq!(parse("1d").unwrap(), Duration::from_secs(86_400));
        assert_eq!(parse("1h30m").unwrap(), Duration::from_secs(5400));
        assert_eq!(parse(" 90 ").unwrap(), Duration::from_secs(90));
        assert_eq!(parse("45S").unwrap(), Duration::from_secs(45));
    }

    #[test]
    fn invalid() {
        for bad in [
            "",
            "h",
            "0",
            "0m",
            "abc",
            "1x",
            "1.5h",
            "-1h",
            "999999d",
            "99999999999999999999s",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
