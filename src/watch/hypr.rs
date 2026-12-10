//! Hyprland socket2 event lines and the `j/activewindow` reply. Pure.
//!
//! Web-app classes are normalized here, before anything else sees them: the path and
//! profile part of a `<browser>-<host>__<path>-<Profile>` class never leave this module.

use serde_json::Value;

/// `app` of every web-app window; the host goes to `domain`.
pub const WEBAPP_CLASS: &str = "chrome-webapp";

/// The socket2 events the watcher uses. Addresses are hex without `0x`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HyprEvent {
    /// `class` is already normalized ([`normalize_class`]).
    ActiveWindow {
        class: String,
        title: String,
        domain: Option<String>,
    },
    ActiveWindowV2 {
        addr: String,
    },
    WindowTitleV2 {
        addr: String,
        title: String,
    },
    Workspace {
        id: i64,
        name: String,
    },
}

/// The focused window right after a (re)connect. All empty = nothing focused.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Seed {
    pub addr: String,
    pub class: String,
    pub title: String,
    pub domain: Option<String>,
    /// Workspace name.
    pub workspace: Option<String>,
}

/// One socket2 line (without `\n`). Unknown events and malformed lines give `None`.
#[must_use]
pub fn parse_line(line: &str) -> Option<HyprEvent> {
    let (event, payload) = line.split_once(">>")?;
    match event {
        "activewindow" => {
            let (class, title) = payload.split_once(',')?;
            let (class, domain) = normalize_class(class);
            Some(HyprEvent::ActiveWindow {
                class,
                title: title.to_owned(),
                domain,
            })
        }
        "activewindowv2" => Some(HyprEvent::ActiveWindowV2 {
            addr: strip_0x(payload).to_owned(),
        }),
        "windowtitlev2" => {
            let (addr, title) = payload.split_once(',')?;
            Some(HyprEvent::WindowTitleV2 {
                addr: strip_0x(addr).to_owned(),
                title: title.to_owned(),
            })
        }
        "workspacev2" => {
            let (id, name) = payload.split_once(',')?;
            Some(HyprEvent::Workspace {
                id: id.parse().ok()?,
                name: name.to_owned(),
            })
        }
        _ => None,
    }
}

fn strip_0x(addr: &str) -> &str {
    addr.strip_prefix("0x").unwrap_or(addr)
}

/// The reply to `j/activewindow`. `{}` (nothing focused) gives an empty [`Seed`];
/// anything that is not a JSON object gives `None`.
#[must_use]
pub fn parse_activewindow_json(bytes: &[u8]) -> Option<Seed> {
    let v: Value = serde_json::from_slice(bytes).ok()?;
    let obj = v.as_object()?;
    let text = |k: &str| obj.get(k).and_then(Value::as_str).unwrap_or_default();
    let (class, domain) = normalize_class(text("class"));
    Some(Seed {
        addr: strip_0x(text("address")).to_owned(),
        class,
        title: text("title").to_owned(),
        domain,
        workspace: obj
            .get("workspace")
            .and_then(|w| w.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// A Chromium-family web-app class `<browser>-<host>__<path>-<Profile>` (`chrome-`,
/// `brave-`, `msedge-`, ...): `Some(Some(host))`, or `Some(None)` when the host is not
/// a plain host name. Other classes give `None`.
#[must_use]
pub fn webapp_domain(class: &str) -> Option<Option<String>> {
    let (head, _) = class.split_once("__")?;
    let (browser, host) = head.split_once('-')?;
    if browser.is_empty()
        || !browser
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return None;
    }
    let valid = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b':');
    Some(valid.then(|| host.to_owned()))
}

/// `(app, domain)`: web-app classes become `(WEBAPP_CLASS, host)`, so their path and
/// profile are never kept; others `(class, None)`.
#[must_use]
pub fn normalize_class(class: &str) -> (String, Option<String>) {
    match webapp_domain(class) {
        Some(host) => (WEBAPP_CLASS.to_owned(), host),
        None => (class.to_owned(), None),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn window(class: &str, title: &str, domain: Option<&str>) -> HyprEvent {
        HyprEvent::ActiveWindow {
            class: class.to_owned(),
            title: title.to_owned(),
            domain: domain.map(str::to_owned),
        }
    }

    #[test]
    fn parse_title_with_comma_and_gt() {
        assert_eq!(
            parse_line("activewindow>>kitty,a, b >> c"),
            Some(window("kitty", "a, b >> c", None))
        );
    }

    #[test]
    fn empty_class() {
        assert_eq!(parse_line("activewindow>>,"), Some(window("", "", None)));
        assert_eq!(parse_line("activewindow>>nocomma"), None);
    }

    #[test]
    fn unknown_event_ignored() {
        assert_eq!(parse_line("openwindow>>a,b,c,d"), None);
        assert_eq!(parse_line("garbage"), None);
        assert_eq!(parse_line(""), None);
    }

    #[test]
    fn windowtitlev2_keeps_addr() {
        assert_eq!(
            parse_line("windowtitlev2>>55aa,new, title"),
            Some(HyprEvent::WindowTitleV2 {
                addr: "55aa".to_owned(),
                title: "new, title".to_owned()
            })
        );
        assert_eq!(
            parse_line("activewindowv2>>55aa"),
            Some(HyprEvent::ActiveWindowV2 {
                addr: "55aa".to_owned()
            })
        );
    }

    #[test]
    fn workspacev2_id_and_name() {
        assert_eq!(
            parse_line("workspacev2>>3,code, more"),
            Some(HyprEvent::Workspace {
                id: 3,
                name: "code, more".to_owned()
            })
        );
        assert_eq!(parse_line("workspacev2>>x,code"), None);
    }

    #[test]
    fn webapp_domain_cases() {
        let host = |s: &str| Some(Some(s.to_owned()));
        assert_eq!(
            webapp_domain("chrome-app.example.com__-Default"),
            host("app.example.com")
        );
        assert_eq!(
            webapp_domain("chrome-my-host.io__path_with_under-Profile_1"),
            host("my-host.io")
        );
        assert_eq!(webapp_domain("firefox"), None);
        assert_eq!(webapp_domain("chrome-__x-Default"), Some(None));
        assert_eq!(webapp_domain("google-chrome"), None);
        assert_eq!(webapp_domain("Some-App__x"), None);
    }

    #[test]
    fn webapp_of_any_chromium_browser_is_normalized() {
        for class in [
            "brave-h.io__p-Default",
            "msedge-h.io__p-Default",
            "vivaldi-h.io__p-Default",
        ] {
            assert_eq!(
                normalize_class(class),
                (WEBAPP_CLASS.to_owned(), Some("h.io".to_owned())),
                "{class}"
            );
        }
    }

    #[test]
    fn webapp_with_odd_host_drops_the_class() {
        assert_eq!(
            normalize_class("chrome-my_host.io__secret-Default"),
            (WEBAPP_CLASS.to_owned(), None)
        );
        assert_eq!(normalize_class("firefox"), ("firefox".to_owned(), None));
    }

    #[test]
    fn webapp_class_normalized() {
        let e = parse_line("activewindow>>chrome-h.io__secret_path-Default,T").unwrap();
        assert_eq!(e, window(WEBAPP_CLASS, "T", Some("h.io")));
        let json = br#"{"address":"0x55aa","class":"chrome-h.io__secret_path-Default","title":"T","workspace":{"id":2,"name":"web"}}"#;
        let s = parse_activewindow_json(json).unwrap();
        assert_eq!(
            s,
            Seed {
                addr: "55aa".to_owned(),
                class: WEBAPP_CLASS.to_owned(),
                title: "T".to_owned(),
                domain: Some("h.io".to_owned()),
                workspace: Some("web".to_owned()),
            }
        );
        assert!(!format!("{e:?}{s:?}").contains("secret_path"));
    }

    #[test]
    fn empty_activewindow_json_is_no_window() {
        let s = parse_activewindow_json(b"{}").unwrap();
        assert_eq!(s, Seed::default());
        assert_eq!(parse_activewindow_json(b"not json"), None);
    }
}
