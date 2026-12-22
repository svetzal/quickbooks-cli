//! Calendar dates as QuickBooks writes them. They sort correctly as text.
use anyhow::{Result, ensure};

pub fn check(value: &str) -> Result<()> {
    let bytes = value.as_bytes();
    ensure!(
        bytes.len() == 10
            && bytes[4] == b'-'
            && bytes[7] == b'-'
            && bytes
                .iter()
                .enumerate()
                .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit()),
        "date must be YYYY-MM-DD"
    );
    let y: u32 = value[..4].parse()?;
    let m: u32 = value[5..7].parse()?;
    let d: u32 = value[8..].parse()?;
    let days = match m {
        4 | 6 | 9 | 11 => 30,
        2 if y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400)) => 29,
        2 => 28,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => 0,
    };
    ensure!(
        (1900..=9999).contains(&y) && d > 0 && d <= days,
        "invalid calendar date"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_calendar_dates_are_accepted() {
        for value in [
            "2026-02-29",
            "2026-13-01",
            "2026-00-01",
            "2026-01-00",
            "ééééé",
            "2026-1-1",
        ] {
            assert!(check(value).is_err(), "{value}");
        }
        assert!(check("2024-02-29").is_ok());
    }
}
