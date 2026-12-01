//! Configuration file loading.
//! Shared kernel. No feature knowledge.

use std::path::{Path, PathBuf};

use super::error::{Error, Result};
use super::time::{Cutoff, DEFAULT_DAY_CUTOFF};

/// User settings from `config.toml`. Every key is optional.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub day_cutoff: Cutoff,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            day_cutoff: DEFAULT_DAY_CUTOFF,
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    day_cutoff: Option<String>,
}

/// Parse config text. Errors never carry file content: unknown keys name the
/// key, everything else names only the line.
pub fn parse(text: &str) -> Result<Config> {
    let raw: Raw = toml::from_str(text).map_err(|e| {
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
    use jiff::civil::time;

    #[test]
    fn empty_is_default() {
        assert_eq!(parse("").unwrap(), Config::default());
    }

    #[test]
    fn cutoff_parsed() {
        let c = parse("day_cutoff = \"05:30\"").unwrap();
        assert_eq!(c.day_cutoff, Cutoff(time(5, 30, 0, 0)));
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

    #[test]
    fn present_file_is_read() {
        let p = std::env::temp_dir().join(format!("lt-cfg-{}-some.toml", std::process::id()));
        std::fs::write(&p, "day_cutoff = \"06:15\"\n").unwrap();
        let c = load(&p).unwrap();
        std::fs::remove_file(&p).unwrap();
        assert_eq!(c.day_cutoff, Cutoff(time(6, 15, 0, 0)));
    }
}
