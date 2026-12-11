//! The words `oldest` and `latest` in place of a version of a container
//! image, and the end-of-life data that gives them a meaning.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::component::Data;

/// A word that stands for a supported version of a product.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Word {
    Oldest,
    Latest,
}

impl Word {
    /// The word that the version `version` is, when it is one.
    pub(crate) fn parse(version: &str) -> Option<Word> {
        match version {
            "oldest" => Some(Word::Oldest),
            "latest" => Some(Word::Latest),
            _ => None,
        }
    }

    /// What a supported version that the word passes over is, compared with
    /// the version that the word settles on.
    pub(crate) fn passed_over(self) -> &'static str {
        match self {
            Word::Oldest => "older",
            Word::Latest => "newer",
        }
    }
}

/// Where the end-of-life data of the product `product` is.
pub(crate) fn url(product: &str) -> String {
    format!("https://endoflife.date/api/{product}.json")
}

/// The versions in the end-of-life data `data` that are supported on the day
/// `today`, which is a date such as `2026-12-11`. The first is the one that
/// was released first. Fails with what is wrong with the data.
pub(crate) fn supported(data: &str, today: &str) -> Result<Vec<String>, String> {
    let data: Data = serde_json::from_str(data).map_err(|e| format!("it is not JSON ({e})"))?;
    let cycles = data.as_array().ok_or("it is not a list of versions")?;
    let mut versions = Vec::new();
    for cycle in cycles {
        let version = match &cycle["cycle"] {
            Data::String(version) => version.clone(),
            Data::Number(version) => version.to_string(),
            _ => return Err("a version in it has no \"cycle\", which is the version's name".to_string()),
        };
        let ended = match &cycle["eol"] {
            Data::Bool(ended) => *ended,
            // The version is supported until the date.
            Data::String(end) => end.as_str() <= today,
            _ => {
                return Err(format!(
                    "the \"eol\" of the version {version} is neither a date nor true nor false"
                ));
            }
        };
        if !ended {
            versions.push((cycle["releaseDate"].as_str().unwrap_or("").to_string(), version));
        }
    }
    // The data lists the newest version first, which decides between two
    // versions of one release date.
    versions.reverse();
    versions.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(versions.into_iter().map(|(_, version)| version).collect())
}

/// The day that it is now, in UTC, as a date such as `2026-12-11`.
pub(crate) fn today() -> String {
    date(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs()))
}

/// The day in UTC that holds the moment `seconds` after the start of 1970,
/// as a date such as `2026-12-11`.
fn date(seconds: u64) -> String {
    // Howard Hinnant's `civil_from_days`, for a day that is not before 1970.
    let days = seconds / 86_400 + 719_468;
    let (era, day_of_era) = (days / 146_097, days % 146_097);
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::date;

    #[test]
    fn a_moment_is_in_the_day_of_its_date_in_utc() {
        // Each count of seconds is from `date --utc --date=DATE +%s`.
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(86_399), "1970-01-01");
        assert_eq!(date(951_782_400), "2000-02-29");
        assert_eq!(date(1_709_251_199), "2024-02-29");
        assert_eq!(date(1_709_251_200), "2024-03-01");
        assert_eq!(date(1_796_947_200), "2026-12-11");
        assert_eq!(date(1_798_761_599), "2026-12-31");
        assert_eq!(date(1_798_761_600), "2027-01-01");
    }
}
