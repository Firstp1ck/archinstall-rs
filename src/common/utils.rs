use crate::app::AppState;

impl AppState {
    pub fn is_ascii_only(input: &str) -> bool {
        input.is_ascii()
    }
}

/// Redact sensitive data (passwords) from shell command strings before logging/printing.
///
/// Currently handles:
/// - echo "user:password" | chpasswd  -> echo "user:<REDACTED>" | chpasswd
/// - echo 'user:password' | chpasswd  -> echo 'user:<REDACTED>' | chpasswd
/// - echo "pass" | cryptsetup ...     -> echo "<REDACTED>" | cryptsetup ...
/// - echo 'pass' | cryptsetup ...     -> echo '<REDACTED>' | cryptsetup ...
/// - printf '%s' 'pass' | cryptsetup  -> printf '%s' '<REDACTED>' | cryptsetup ...
/// - printf "%s" "pass" | cryptsetup -> printf "%s" "<REDACTED>" | cryptsetup ...
/// - scheme://user:pass@host, scheme://user@host -> scheme://***@host (anywhere in the text)
pub fn redact_command_for_logging(command: &str) -> String {
    let mut redacted = mask_url_userinfo(command);

    // Helper to redact the first quoted string after an `echo ` segment
    fn redact_after_echo_segment(s: &mut String, replacement_fn: impl FnOnce(&str) -> String) {
        if let Some(echo_idx) = s.find("echo ") {
            let rest = &s[echo_idx + 5..];
            // Find opening quote ' or "
            let mut open_quote_char = '\0';
            let mut rel_start = 0usize;
            for (i, ch) in rest.char_indices() {
                if ch == '"' || ch == '\'' {
                    open_quote_char = ch;
                    rel_start = i + 1; // start of inner content
                    break;
                }
            }
            if open_quote_char != '\0'
                && let Some(rel_end) = rest[rel_start..].find(open_quote_char)
            {
                let start_abs = echo_idx + 5 + rel_start;
                let end_abs = start_abs + rel_end;
                let inner = s[start_abs..end_abs].to_string();
                let replacement = replacement_fn(&inner);
                s.replace_range(start_abs..end_abs, &replacement);
            }
        }
    }

    // Redact passwords piped to chpasswd (keep username)
    if redacted.contains("chpasswd") {
        redact_after_echo_segment(&mut redacted, |inner| {
            if let Some(colon_idx) = inner.find(':') {
                let user = &inner[..colon_idx];
                format!("{user}:<REDACTED>")
            } else {
                "<REDACTED>".to_string()
            }
        });
    }

    // Redact plaintext passphrases piped to cryptsetup
    if redacted.contains("cryptsetup") && redacted.contains("echo ") {
        redact_after_echo_segment(&mut redacted, |_inner| "<REDACTED>".to_string());
    }

    // printf '%s' '…' | cryptsetup (legacy / external shell strings)
    if redacted.contains("cryptsetup") && redacted.contains("printf ") {
        redact_printf_pipeline_to_cryptsetup(&mut redacted);
    }

    redacted
}

/// Replaces the userinfo of every `scheme://userinfo@host` with `***`. Repository `Server =`
/// lines from the live pacman.conf (even disabled ones) and custom repository URLs reach the
/// logs inside the effective-configuration step, and mirror credentials travel in userinfo.
/// The authority ends at the first `/`, `?`, `#` or whitespace, as in a URL; its last `@`
/// separates userinfo from the host, so an unencoded `@` in a password is masked as well.
pub(crate) fn mask_url_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find("://") {
        let (before, after_scheme) = rest.split_at(idx + 3);
        out.push_str(before);
        let authority_len = after_scheme
            .find(|c: char| matches!(c, '/' | '?' | '#') || c.is_whitespace())
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..authority_len];
        match authority.rfind('@') {
            Some(at) => {
                out.push_str("***");
                out.push_str(&authority[at..]);
            }
            None => out.push_str(authority),
        }
        rest = &after_scheme[authority_len..];
    }
    out.push_str(rest);
    out
}

/// Redact the secret argument in `printf '%s' 'SECRET' | cryptsetup` (and `"%s"` / `"…"`).
/// Uses a conservative rewrite: everything from the first `printf '%s'` / `printf "%s"` up to
/// `| cryptsetup` is replaced with `printf '%s' '<REDACTED>' ` so embedded `'` in passphrases
/// cannot leak via a naive quoted span.
fn redact_printf_pipeline_to_cryptsetup(s: &mut String) {
    let Some(pipe_idx) = s.rfind("| cryptsetup") else {
        return;
    };
    let head = &s[..pipe_idx];
    let tail = &s[pipe_idx..];
    let Some(fmt_start) = head
        .find("printf '%s'")
        .or_else(|| head.find("printf \"%s\""))
    else {
        return;
    };
    let before = &s[..fmt_start];
    *s = format!("{before}printf '%s' '<REDACTED>' {tail}");
}

/// Remove ANSI escape/control sequences from a single line of terminal output.
/// This strips CSI (ESC[...<final>), OSC (ESC]...BEL or ESC\), and other ESC-initiated sequences.
pub fn strip_ansi_escape_codes(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut i: usize = 0;
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    while i < len {
        if bytes[i] == 0x1B {
            // ESC sequence
            if i + 1 >= len {
                // trailing ESC, drop
                break;
            }
            let next = bytes[i + 1];
            match next as char {
                '[' => {
                    // CSI: ESC [ ... <final 0x40..0x7E>
                    i += 2;
                    while i < len {
                        let b = bytes[i];
                        i += 1;
                        if (0x40..=0x7E).contains(&b) {
                            break;
                        }
                    }
                }
                ']' => {
                    // OSC: ESC ] ... BEL (0x07) or ST (ESC \)
                    i += 2;
                    while i < len {
                        if bytes[i] == 0x07 {
                            i += 1; // consume BEL
                            break;
                        }
                        if bytes[i] == 0x1B && i + 1 < len && bytes[i + 1] == b'\\' {
                            i += 2; // consume ESC \\
                            break;
                        }
                        i += 1;
                    }
                }
                'P' | 'X' | '^' | '_' => {
                    // DCS/SOS/PM/APC: ESC <type> ... ST (ESC \)
                    i += 2;
                    while i < len {
                        if bytes[i] == 0x1B && i + 1 < len && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                _ => {
                    // Single-char sequences like ESC( B etc. Skip ESC and the next byte
                    i += 2;
                }
            }
            continue;
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

/// Detect total system RAM by reading `/proc/meminfo`.
/// Returns MiB. Falls back to 4096 MiB (4 GiB) if detection fails.
pub fn detect_ram_mib() -> u64 {
    if let Ok(contents) = std::fs::read_to_string("/proc/meminfo") {
        for line in contents.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                let trimmed = rest.trim();
                if let Some(kb_str) = trimmed.strip_suffix(" kB")
                    && let Ok(kb) = kb_str.trim().parse::<u64>()
                {
                    return kb / 1024;
                }
            }
        }
    }
    4096
}

/// Compute optimal swap partition size in MiB based on detected RAM.
/// - RAM <= 8 GiB: swap = RAM (at least 1 GiB)
/// - RAM >  8 GiB: swap = 8 GiB + half of the excess
/// - Maximum: 16 GiB
pub fn compute_swap_size_mib(ram_mib: u64) -> u64 {
    let ram_mib = ram_mib.max(1024);
    let swap_mib = if ram_mib <= 8192 {
        ram_mib
    } else {
        8192 + (ram_mib - 8192) / 2
    };
    swap_mib.min(16384)
}

/// Sanitize a terminal output line for safe rendering inside the TUI.
/// Removes carriage returns, backspaces and ANSI escape sequences.
pub fn sanitize_terminal_output_line(input: &str) -> String {
    // 1) Turn carriage returns into newlines so progress updates become separate lines; drop BEL
    let mut tmp = input.replace('\r', "\n");
    tmp = tmp.replace('\x07', "");

    // 2) Interpret backspaces by removing the previous visible char
    let mut buf = String::with_capacity(tmp.len());
    for ch in tmp.chars() {
        match ch {
            '\u{0008}' => {
                buf.pop();
            }
            // Replace tabs with a single space to avoid layout issues
            '\t' => buf.push(' '),
            // Skip other non-printable C0 controls (except newline which we keep)
            c if (c < ' ' && c != '\n') => {}
            c => buf.push(c),
        }
    }

    // 3) Strip ANSI sequences last
    strip_ansi_escape_codes(&buf)
}
