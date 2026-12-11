//! The memory limit of an instance: the `--memory-limit` option, and the
//! containment settings that hold the limit.

use serde_json::json;

use crate::Error;
use crate::component::Data;
use crate::containment::Kind;

/// The name of the option, without its dashes, and its key among the saved
/// options.
pub(crate) const OPTION: &str = "memory-limit";

/// The value of the option that stands for no limit.
pub(crate) const NONE: &str = "none";

/// The field of the settings that holds the containment settings: a record
/// with `implementation`, which is `"kernel-enforced"` or `"best-effort"`,
/// and `memory_limit`, a number of bytes, which is absent when the instance
/// has no limit. A configure hook can set or remove `memory_limit`.
pub(crate) const CONTAINMENT: &str = "containment";

const MEMORY_LIMIT: &str = "memory_limit";

/// Reads a value of `--memory-limit`: a whole number of bytes, or a whole
/// number followed by `K`, `M`, `G`, or `T` in either case, for that power of
/// 1024. `none` gives `None`. The limit is at least one byte.
pub(crate) fn parse(value: &str) -> Result<Option<u64>, Error> {
    if value == NONE {
        return Ok(None);
    }
    let digits = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let power = match value[digits.len()..].to_ascii_uppercase().as_str() {
        "" => Some(0),
        "K" => Some(1),
        "M" => Some(2),
        "G" => Some(3),
        "T" => Some(4),
        _ => None,
    };
    let all_digits = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    power
        .filter(|_| all_digits)
        .and_then(|power| digits.parse::<u64>().ok()?.checked_mul(1024u64.pow(power)))
        .filter(|bytes| *bytes > 0)
        .map(Some)
        .ok_or_else(|| {
            Error::new(format!(
                "--{OPTION} {value}: the value must be a size, such as 512M or 4G (a whole number \
                 of bytes, or a whole number with K, M, G, or T), or {NONE}"
            ))
        })
}

/// `bytes` as a value of `--memory-limit`, with the largest unit that gives
/// a whole number.
pub(crate) fn size(bytes: u64) -> String {
    let (mut number, mut unit) = (bytes, 0);
    while unit < 4 && number > 0 && number % 1024 == 0 {
        number /= 1024;
        unit += 1;
    }
    format!("{number}{}", ["", "K", "M", "G", "T"][unit])
}

/// The containment settings as they are before the first configure hook.
pub(crate) fn settings(kind: Kind, limit: Option<u64>) -> Data {
    let mut settings = json!({ "implementation": kind.name() });
    if let Some(bytes) = limit {
        settings[MEMORY_LIMIT] = json!(bytes);
    }
    settings
}

/// The memory limit that `settings` hold, in bytes. Fails when the
/// containment settings are not a record, or when the limit is not a whole
/// number of bytes that is at least 1.
pub(crate) fn limit_of(settings: &Data) -> Result<Option<u64>, Error> {
    let containment = match settings.get(CONTAINMENT) {
        Some(Data::Object(containment)) => containment,
        other => {
            let found = other.unwrap_or(&Data::Null);
            return Err(Error::new(format!(
                "the settings field \"{CONTAINMENT}\" must be a record, and it is {found}"
            )));
        }
    };
    let limit = match containment.get(MEMORY_LIMIT) {
        None | Some(Data::Null) => return Ok(None),
        Some(limit) => limit,
    };
    // A number that Lua computed with `^` or `/` arrives as a float.
    let whole = limit.as_f64().filter(|bytes| bytes.fract() == 0.0 && *bytes < u64::MAX as f64);
    limit
        .as_u64()
        .or(whole.filter(|bytes| *bytes >= 1.0).map(|bytes| bytes as u64))
        .filter(|bytes| *bytes > 0)
        .map(Some)
        .ok_or_else(|| {
            Error::new(format!(
                "the settings field \"{CONTAINMENT}.{MEMORY_LIMIT}\" must be a whole number of \
                 bytes that is at least 1, and it is {limit}"
            ))
        })
}
