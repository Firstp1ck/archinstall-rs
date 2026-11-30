//! Rules for names from the UI or a loaded configuration that end up in target files and
//! shell command lines: the hostname, the timezone, and package names.
//!
//! The install gate checks every value with these functions before anything runs, so a
//! hand-edited configuration cannot put shell syntax or path components into a command.

/// Linux `HOST_NAME_MAX`; systemd's `hostname_is_valid` uses the same bound.
pub const HOSTNAME_MAX_LEN: usize = 64;

/// Returns why `name` cannot be the static hostname, or `None` when it is valid.
///
/// Rule: dot-separated labels of 1 to 63 ASCII letters, digits or `-`, none starting or
/// ending with `-`, at most [`HOSTNAME_MAX_LEN`] characters in total (RFC 1123).
pub fn hostname_error(name: &str) -> Option<String> {
    const RULE: &str = "Hostname must be at most 64 characters of letters, digits, '-' and \
                        '.', with no label starting or ending with '-' and no empty label";
    if name.is_empty() {
        return Some("Hostname must not be empty".into());
    }
    let labels_ok = name.split('.').all(|label| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    });
    if name.len() <= HOSTNAME_MAX_LEN && labels_ok {
        None
    } else {
        Some(RULE.into())
    }
}

/// Returns why `zone` cannot be a timezone name, or `None` when it is valid.
///
/// Rule: `/`-separated components of ASCII letters, digits, `_`, `+` and `-`, none empty,
/// `.` or `..`, and not starting with `-`. This is the shape of tzdata names such as
/// `America/Argentina/Buenos_Aires` or `Etc/GMT+5`; whether the zone exists is checked on the
/// target when the link is created.
pub fn timezone_error(zone: &str) -> Option<String> {
    let ok = !zone.is_empty()
        && !zone.starts_with('-')
        && zone.split('/').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-'))
        });
    if ok {
        None
    } else {
        Some(format!("Timezone '{zone}' is not a timezone name"))
    }
}

/// Returns why `name` cannot be a package name, or `None` when it is valid.
///
/// Rule from PKGBUILD(5): alphanumerics and `@ . _ + -`, not starting with `-` or `.`.
pub fn package_name_error(name: &str) -> Option<String> {
    let ok = !name.is_empty()
        && !name.starts_with(['-', '.'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '+' | '-'));
    if ok {
        None
    } else {
        Some(format!(
            "Package '{name}' is not a package name (letters, digits and @._+- only, not \
             starting with '-' or '.')"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostnames() {
        for ok in [
            "archlinux",
            "vm-1",
            "a",
            "host.example.org",
            "A1",
            &"a".repeat(63),
        ] {
            assert_eq!(hostname_error(ok), None, "{ok}");
        }
        for bad in [
            "",
            "-lead",
            "trail-",
            "two..dots",
            ".lead",
            "under_score",
            "has space",
            "semi;colon",
            "q'uote",
            "ümlaut",
            &"a".repeat(64),
            &format!("{}.{}", "a".repeat(40), "b".repeat(30)),
        ] {
            assert!(hostname_error(bad).is_some(), "{bad:?}");
        }
    }

    #[test]
    fn timezones() {
        for ok in [
            "UTC",
            "Europe/Berlin",
            "America/Argentina/Buenos_Aires",
            "Etc/GMT+5",
            "Etc/GMT-14",
        ] {
            assert_eq!(timezone_error(ok), None, "{ok}");
        }
        for bad in [
            "",
            "../etc/passwd",
            "Europe/../../x",
            "/UTC",
            "Europe//Berlin",
            "UTC;id",
            "-x",
            "Europe/Berlin ",
        ] {
            assert!(timezone_error(bad).is_some(), "{bad:?}");
        }
    }

    #[test]
    fn package_names() {
        for ok in [
            "base",
            "linux-firmware",
            "gtk+3",
            "lib32-gcc-libs",
            "python3.12",
            "foo@bar",
            "Some_Pkg",
        ] {
            assert_eq!(package_name_error(ok), None, "{ok}");
        }
        for bad in ["", "-Syu", ".hidden", "a b", "x;id", "$(id)", "a/b", "a'b"] {
            assert!(package_name_error(bad).is_some(), "{bad:?}");
        }
    }
}
