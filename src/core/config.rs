//! Configuration file loading.
//! Shared kernel. No feature knowledge.

use std::path::{Path, PathBuf};

use jiff::civil::Weekday;

use super::error::{Error, Result};
use super::time::{Cutoff, DEFAULT_DAY_CUTOFF};

/// User settings from `config.toml`. Every key is optional.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub day_cutoff: Cutoff,
    /// Report rounding unit in minutes; 0 = no rounding.
    pub round_minutes: u32,
    /// Report drops topics shorter than this per day; 0 = keep all.
    pub min_minutes: u32,
    /// Attribution weight of the foreground timer topic.
    pub foreground_weight: u32,
    /// Attribution weight of each background (agent) topic.
    pub background_weight: u32,
    /// Days raw activity text is kept after a day is locked; also the
    /// standalone sensor file cap.
    pub raw_retention_days: u32,
    /// Weekdays with no nudge and no report request.
    pub off_days: Vec<Weekday>,
}

/// Default report rounding unit (design §14.4).
pub const DEFAULT_ROUND_MINUTES: u32 = 15;
/// Default minimum topic time per day in reports; 0 = off.
pub const DEFAULT_MIN_MINUTES: u32 = 0;
/// Default foreground weight: the timer counts twice an agent (design D16).
pub const DEFAULT_FOREGROUND_WEIGHT: u32 = 2;
/// Default background weight per agent topic (design D16).
pub const DEFAULT_BACKGROUND_WEIGHT: u32 = 1;
/// Default days raw text is kept after a day is locked.
pub const DEFAULT_RAW_RETENTION_DAYS: u32 = 30;
/// Default off days: the weekend.
pub const DEFAULT_OFF_DAYS: [Weekday; 2] = [Weekday::Saturday, Weekday::Sunday];
/// Largest accepted value for `raw_retention_days`.
const MAX_RETENTION_DAYS: i64 = 3650;
/// Largest accepted attribution weight.
const MAX_WEIGHT: i64 = 100;
/// Largest accepted value for the minute keys.
const MAX_MINUTES: i64 = 240;

impl Default for Config {
    fn default() -> Self {
        Self {
            day_cutoff: DEFAULT_DAY_CUTOFF,
            round_minutes: DEFAULT_ROUND_MINUTES,
            min_minutes: DEFAULT_MIN_MINUTES,
            foreground_weight: DEFAULT_FOREGROUND_WEIGHT,
            background_weight: DEFAULT_BACKGROUND_WEIGHT,
            raw_retention_days: DEFAULT_RAW_RETENTION_DAYS,
            off_days: DEFAULT_OFF_DAYS.to_vec(),
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    day_cutoff: Option<String>,
    round_minutes: Option<i64>,
    min_minutes: Option<i64>,
    raw_retention_days: Option<i64>,
    off_days: Option<Vec<String>>,
    attribution: Option<RawAttribution>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAttribution {
    foreground_weight: Option<i64>,
    background_weight: Option<i64>,
}

fn weight(key: &str, v: i64) -> Result<u32> {
    u32::try_from(v)
        .ok()
        .filter(|w| (1..=MAX_WEIGHT).contains(&i64::from(*w)))
        .ok_or_else(|| Error::ConfigParse(format!("{key}: expected 1..={MAX_WEIGHT}")))
}

fn minutes(key: &str, v: i64) -> Result<u32> {
    if (0..=MAX_MINUTES).contains(&v) {
        u32::try_from(v)
            .map_err(|_| Error::ConfigParse(format!("{key}: expected 0..={MAX_MINUTES} minutes")))
    } else {
        Err(Error::ConfigParse(format!(
            "{key}: expected 0..={MAX_MINUTES} minutes"
        )))
    }
}

fn days(key: &str, v: i64) -> Result<u32> {
    u32::try_from(v)
        .ok()
        .filter(|d| (1..=MAX_RETENTION_DAYS).contains(&i64::from(*d)))
        .ok_or_else(|| Error::ConfigParse(format!("{key}: expected 1..={MAX_RETENTION_DAYS} days")))
}

fn weekday(key: &str, name: &str) -> Result<Weekday> {
    match name.to_ascii_lowercase().as_str() {
        "mon" => Ok(Weekday::Monday),
        "tue" => Ok(Weekday::Tuesday),
        "wed" => Ok(Weekday::Wednesday),
        "thu" => Ok(Weekday::Thursday),
        "fri" => Ok(Weekday::Friday),
        "sat" => Ok(Weekday::Saturday),
        "sun" => Ok(Weekday::Sunday),
        _ => Err(Error::ConfigParse(format!(
            "{key}: expected weekday names mon..sun"
        ))),
    }
}

/// Parse config text. Errors never carry file content: unknown keys name the
/// key, everything else names only the line.
pub fn parse(text: &str) -> Result<Config> {
    let raw: RawConfig = toml::from_str(text).map_err(|e| {
        let msg = e.message();
        if msg.contains("unknown field")
            && let Some(key) = msg.split('`').nth(1)
        {
            return Error::ConfigUnknownKey(key.to_owned());
        }
        // Other messages can embed the offending value, so report the line only.
        let line = e
            .span()
            .map(|r| text.get(..r.start).unwrap_or("").matches('\n').count() + 1);
        Error::ConfigParse(match line {
            Some(n) => format!("invalid config at line {n}"),
            None => "invalid config".to_owned(),
        })
    })?;
    let mut config = Config::default();
    if let Some(s) = raw.day_cutoff {
        let t: jiff::civil::Time = s
            .parse()
            .map_err(|_| Error::ConfigParse("day_cutoff: expected HH:MM".to_owned()))?;
        config.day_cutoff = Cutoff(t);
    }
    if let Some(v) = raw.round_minutes {
        config.round_minutes = minutes("round_minutes", v)?;
    }
    if let Some(v) = raw.min_minutes {
        config.min_minutes = minutes("min_minutes", v)?;
    }
    if let Some(v) = raw.raw_retention_days {
        config.raw_retention_days = days("raw_retention_days", v)?;
    }
    if let Some(names) = raw.off_days {
        let mut parsed = Vec::new();
        for n in &names {
            let d = weekday("off_days", n)?;
            if !parsed.contains(&d) {
                parsed.push(d);
            }
        }
        config.off_days = parsed;
    }
    if let Some(a) = raw.attribution {
        if let Some(v) = a.foreground_weight {
            config.foreground_weight = weight("foreground_weight", v)?;
        }
        if let Some(v) = a.background_weight {
            config.background_weight = weight("background_weight", v)?;
        }
    }
    Ok(config)
}

/// Load the config file. A missing file yields defaults and is never created.
pub fn load(path: &Path) -> Result<Config> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(e.into()),
    }
}

/// `<XDG_CONFIG_HOME or ~/.config>/lazytrack/config.toml`.
pub fn default_path() -> Result<PathBuf> {
    let base = super::xdg_dir(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
        ".config",
    )?;
    Ok(base.join("lazytrack").join("config.toml"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn rounding_defaults() {
        let c = Config::default();
        assert_eq!((c.round_minutes, c.min_minutes), (15, 0));
    }

    #[test]
    fn rounding_keys_parsed() {
        let c = parse("round_minutes = 6\nmin_minutes = 2").unwrap();
        assert_eq!((c.round_minutes, c.min_minutes), (6, 2));
    }

    #[test]
    fn attribution_weights() {
        let c = parse("[attribution]\nforeground_weight = 3\nbackground_weight = 1").unwrap();
        assert_eq!((c.foreground_weight, c.background_weight), (3, 1));
        let d = parse("").unwrap();
        assert_eq!(
            (d.foreground_weight, d.background_weight),
            (DEFAULT_FOREGROUND_WEIGHT, DEFAULT_BACKGROUND_WEIGHT)
        );
        for bad in ["0", "-1", "101"] {
            let t = format!("[attribution]\nforeground_weight = {bad}");
            assert!(matches!(parse(&t), Err(Error::ConfigParse(_))), "{bad}");
        }
        let e = parse("[attribution]\nweight = 1").unwrap_err();
        assert!(
            matches!(e, Error::ConfigUnknownKey(ref k) if k == "weight"),
            "{e}"
        );
    }

    #[test]
    fn retention_key_parsed() {
        assert_eq!(
            parse("raw_retention_days = 7").unwrap().raw_retention_days,
            7
        );
    }

    #[test]
    fn retention_key_out_of_range_names_key() {
        for bad in ["0", "3651", "-5", "99999"] {
            let e = parse(&format!("raw_retention_days = {bad}")).unwrap_err();
            let m = e.to_string();
            assert!(matches!(e, Error::ConfigParse(_)));
            assert!(m.contains("raw_retention_days"), "{m}");
            assert!(bad == "0" || !m.contains(bad), "{m}");
        }
    }

    #[test]
    fn off_days_parsed() {
        assert_eq!(
            parse("off_days = [\"fri\", \"MON\"]").unwrap().off_days,
            vec![Weekday::Friday, Weekday::Monday]
        );
    }

    #[test]
    fn off_days_unknown_name_names_key() {
        let e = parse("off_days = [\"funday\"]").unwrap_err();
        let m = e.to_string();
        assert!(matches!(e, Error::ConfigParse(_)));
        assert!(m.contains("off_days"), "{m}");
        assert!(!m.contains("funday"), "{m}");
    }

    #[test]
    fn off_days_empty_allowed() {
        assert_eq!(
            parse("off_days = []").unwrap().off_days,
            Vec::<Weekday>::new()
        );
    }

    #[test]
    fn retention_defaults_equal_consts() {
        let c = parse("").unwrap();
        assert_eq!(c.raw_retention_days, DEFAULT_RAW_RETENTION_DAYS);
        assert_eq!(c.off_days, DEFAULT_OFF_DAYS.to_vec());
        assert_eq!(c, Config::default());
    }

    #[test]
    fn round_out_of_range_rejected() {
        assert!(matches!(
            parse("round_minutes = 999"),
            Err(Error::ConfigParse(_))
        ));
    }

    #[test]
    fn unknown_key_named() {
        let e = parse("day_cuttoff = \"04:00\"").unwrap_err();
        assert!(
            matches!(e, Error::ConfigUnknownKey(ref k) if k == "day_cuttoff"),
            "{e}"
        );
    }

    #[test]
    fn bad_cutoff_rejected() {
        assert!(matches!(
            parse("day_cutoff = \"25:00\""),
            Err(Error::ConfigParse(_))
        ));
    }

    #[test]
    fn syntax_error_has_no_file_content() {
        let e = parse("day_cutoff = \"secret-value").unwrap_err();
        assert!(matches!(e, Error::ConfigParse(_)));
        assert!(!e.to_string().contains("secret-value"));
    }

    #[test]
    fn wrong_type_names_line_not_value() {
        let e = parse("\n\nday_cutoff = 12345").unwrap_err();
        let m = e.to_string();
        assert!(matches!(e, Error::ConfigParse(_)));
        assert!(!m.contains("12345"), "{m}");
        assert!(m.contains("line 3"), "{m}");
    }

    #[test]
    fn missing_file_is_default_and_not_created() {
        let p = std::env::temp_dir().join(format!("lt-cfg-{}-none.toml", std::process::id()));
        assert_eq!(load(&p).unwrap(), Config::default());
        assert!(!p.exists());
    }
}
