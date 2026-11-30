//! Rules for account names and passwords that end up as `user:password` lines on the
//! stdin of `chpasswd` (see [`crate::common::install_cmd::InstallCmd::Chpasswd`]).
//!
//! Input popups, `validate_install_requirements` and the chpasswd payload builder all
//! call these functions so the accepted set is decided in one place.

/// shadow's `useradd` rejects longer names by default (`USER_NAME_MAX_LENGTH`).
pub const USERNAME_MAX_LEN: usize = 32;

/// Arch builds chpasswd with PAM, and `pam_unix` rejects passwords longer than
/// `PAM_MAX_RESP_SIZE` (512 bytes), even for root. Rejecting them here reports the problem
/// before any destructive step instead of failing in "System configuration" after pacstrap.
/// The secondary bound, chpasswd's `BUFSIZ` line buffer (8192 on glibc), is far above this.
pub const PASSWORD_MAX_BYTES: usize = 512;

/// Returns why `name` cannot be used as a login name, or `None` when it is valid.
///
/// Rule: `^[a-z_][a-z0-9_-]*\$?$`, at most [`USERNAME_MAX_LEN`] characters. This is the
/// Arch/shadow portable rule; it also guarantees the name has no `:` (the chpasswd field
/// separator), no whitespace and no shell metacharacter other than a trailing `$`.
pub fn username_error(name: &str) -> Option<String> {
    const RULE: &str = "Username must start with a lowercase letter or '_', contain only \
                        lowercase letters, digits, '_' or '-', optionally end with '$', and \
                        be at most 32 characters";
    if name.is_empty() {
        return Some("Username must not be empty".into());
    }
    if name.len() > USERNAME_MAX_LEN {
        return Some(RULE.into());
    }
    let body = name.strip_suffix('$').unwrap_or(name);
    let mut chars = body.chars();
    let first_ok = matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c == '_');
    let rest_ok =
        chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    if first_ok && rest_ok {
        None
    } else {
        Some(RULE.into())
    }
}

/// Returns why `password` cannot be passed to chpasswd, or `None` when it is valid.
/// Emptiness is not checked here; callers decide whether a password is required.
///
/// chpasswd (shadow `src/chpasswd.c`) splits each line at the FIRST `:` with `stpsep`, so
/// `:` inside the password is kept verbatim and is allowed. It strips only `\n`, so `\r`
/// would become part of the stored password, and a `\n` would start a new
/// `user:password` record for an arbitrary user. NUL would truncate the C string.
pub fn password_error(password: &str) -> Option<String> {
    if password.contains(['\n', '\r', '\0']) {
        return Some("Password must not contain line breaks or NUL characters".into());
    }
    if password.len() > PASSWORD_MAX_BYTES {
        return Some(format!(
            "Password must be at most {PASSWORD_MAX_BYTES} bytes"
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_portable_usernames() {
        for name in [
            "eve",
            "_svc",
            "a1",
            "build-bot",
            "x_y-z9",
            "machine$",
            &"a".repeat(32),
        ] {
            assert_eq!(username_error(name), None, "{name}");
        }
    }

    #[test]
    fn rejects_names_that_break_chpasswd_or_shell_lines() {
        for name in [
            "",
            "1abc",
            "-abc",
            "Eve",
            "eve:x",
            "eve x",
            "eve$x",
            "$",
            "a$(id)",
            "e`id`",
            "e'v",
            "e\nv",
            &"a".repeat(33),
        ] {
            assert!(username_error(name).is_some(), "{name:?} must be rejected");
        }
    }

    #[test]
    fn colon_and_shell_metacharacters_are_valid_password_bytes() {
        assert_eq!(password_error("a:b:c"), None);
        assert_eq!(password_error(":"), None);
        assert_eq!(password_error("$ `id` $(x) \\ \" ' :"), None);
    }

    #[test]
    fn line_breaks_nul_and_oversize_passwords_are_rejected() {
        for pw in ["a\nroot:x", "a\r", "a\0b"] {
            assert!(password_error(pw).is_some(), "{pw:?}");
        }
        assert_eq!(password_error(&"p".repeat(PASSWORD_MAX_BYTES)), None);
        assert!(password_error(&"p".repeat(PASSWORD_MAX_BYTES + 1)).is_some());
    }
}
