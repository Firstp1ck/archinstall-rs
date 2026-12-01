//! Repository rules: the optional repositories, custom repository names, URLs and key
//! fingerprints, the one effective `pacman.conf`, and exact package lookups against it.
//!
//! The effective configuration is the live `/etc/pacman.conf` with the selected optional
//! sections enabled, the deselected ones disabled and the custom repositories appended. The
//! install writes it once to [`EFFECTIVE_PACMAN_CONF`], every host-side package command reads
//! it, and the same file becomes the target's `/etc/pacman.conf`, so the database refresh,
//! pacstrap, the dry-run preview and the installed system agree on the repositories.

use crate::core::types::{CustomRepo, RepoSignOption, RepoSignature};

/// Root-only private location of the effective configuration during an install. `/run` is a
/// root-owned tmpfs, so no other user can plant a file or symlink there.
pub const EFFECTIVE_PACMAN_CONF_DIR: &str = "/run/archinstall-rs";
pub const EFFECTIVE_PACMAN_CONF: &str = "/run/archinstall-rs/pacman.conf";

/// The `Include` line of sections this module adds when the live configuration has none.
const MIRRORLIST_INCLUDE: &str = "Include = /etc/pacman.d/mirrorlist";

/// The optional repositories offered in Mirrors & Repositories. AUR is not a pacman section:
/// selecting it builds an AUR helper on the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OptionalRepo {
    /// `[multilib]`.
    Multilib,
    /// `[core-testing]` and `[extra-testing]`, plus `[multilib-testing]` with multilib.
    Testing,
    /// An AUR helper (yay or paru) built on the target.
    Aur,
}

impl OptionalRepo {
    /// Popup order; a popup row index is a position in this list.
    pub const ALL: [OptionalRepo; 3] = [
        OptionalRepo::Multilib,
        OptionalRepo::Testing,
        OptionalRepo::Aur,
    ];

    /// The name shown in the UI and saved in configurations (unchanged from earlier releases).
    pub fn name(self) -> &'static str {
        match self {
            OptionalRepo::Multilib => "multilib",
            OptionalRepo::Testing => "testing",
            OptionalRepo::Aur => "AUR",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|r| r.name().eq_ignore_ascii_case(name.trim()))
    }

    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|r| *r == self)
            .expect("every variant is in ALL")
    }
}

/// Section names a custom repository may not use: `options`, and every official, staging,
/// unstable, debug and legacy repository, so a custom repository can never shadow or
/// duplicate one of them.
pub const RESERVED_SECTION_NAMES: &[&str] = &[
    "options",
    "core",
    "extra",
    "multilib",
    "core-testing",
    "extra-testing",
    "multilib-testing",
    "core-staging",
    "extra-staging",
    "multilib-staging",
    "core-debug",
    "extra-debug",
    "multilib-debug",
    "core-testing-debug",
    "extra-testing-debug",
    "multilib-testing-debug",
    "core-staging-debug",
    "extra-staging-debug",
    "multilib-staging-debug",
    "gnome-unstable",
    "kde-unstable",
    "testing",
    "staging",
    "community",
    "community-testing",
    "community-staging",
];

/// Returns why `name` cannot be the section name of a custom repository, or `None`.
///
/// `base_sections` are the sections of the live `/etc/pacman.conf`; `earlier` are the names
/// of the custom repositories already listed before this one.
pub fn custom_repo_name_error(
    name: &str,
    base_sections: &[String],
    earlier: &[&str],
) -> Option<String> {
    if name.is_empty() {
        return Some("Repository name must not be empty".into());
    }
    if name.starts_with(['-', '.'])
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return Some(format!(
            "Repository name '{name}' may only contain letters, digits, '_', '.' and '-', \
             and must not start with '-' or '.'"
        ));
    }
    if RESERVED_SECTION_NAMES
        .iter()
        .any(|r| r.eq_ignore_ascii_case(name))
    {
        return Some(format!(
            "Repository name '{name}' is reserved for an official repository or pacman's \
             options"
        ));
    }
    if base_sections.iter().any(|s| s.eq_ignore_ascii_case(name)) {
        return Some(format!(
            "Repository '{name}' is already a section of the live /etc/pacman.conf"
        ));
    }
    if earlier.iter().any(|s| s.eq_ignore_ascii_case(name)) {
        return Some(format!("Repository '{name}' is listed more than once"));
    }
    None
}

/// Returns why `url` cannot be the `Server` of a custom repository, or `None`.
///
/// Rule: one `http://`, `https://` or `ftp://` URL with a non-empty host and no whitespace,
/// control characters or `#` (which would start a pacman.conf comment). `$repo` and `$arch`
/// are allowed. `file://` is refused: the installed system keeps the same configuration, and
/// a path that only existed on the live system would break its first `pacman -Sy`.
pub fn custom_repo_url_error(url: &str) -> Option<String> {
    if url.is_empty() {
        return Some("Repository URL must not be empty".into());
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Some("Repository URL must be one URL without spaces".into());
    }
    if url.contains('#') {
        return Some("Repository URL must not contain '#'".into());
    }
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("file:") {
        return Some(
            "Repository URL must not be a file:// path: the installed system keeps this \
             repository, and a path on the live system would not exist there. Serve it over \
             http(s) or ftp instead"
                .into(),
        );
    }
    let Some(rest) = ["http://", "https://", "ftp://"]
        .iter()
        .find_map(|scheme| lower.starts_with(scheme).then(|| &url[scheme.len()..]))
    else {
        return Some(format!(
            "Repository URL '{url}' must start with http://, https:// or ftp://"
        ));
    };
    let authority = rest.split('/').next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("");
    let host = if host_port.starts_with('[') {
        host_port
            .split(']')
            .next()
            .unwrap_or("")
            .trim_start_matches('[')
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return Some(format!("Repository URL '{url}' has no host"));
    }
    None
}

/// A key fingerprint with spaces removed and in upper case, or why it is not one.
pub fn normalize_fingerprint(input: &str) -> Result<String, String> {
    let fpr: String = input
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    if fpr.len() == 40 && fpr.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(fpr)
    } else {
        Err(
            "Key fingerprint must be the full 40 hexadecimal digits (spaces allowed), as \
             printed by `gpg --fingerprint`"
                .into(),
        )
    }
}

/// Whether pacman verifies this repository's signatures, so its key must be imported.
pub fn needs_key(sig: RepoSignature) -> bool {
    !matches!(sig, RepoSignature::Never)
}

/// Every problem with the custom repositories, each naming the repository and how to fix it.
/// Used by the add popups (through the single-field rules), configuration load and the
/// install gate.
pub fn custom_repos_errors(repos: &[CustomRepo], base_sections: &[String]) -> Vec<String> {
    let mut errors = Vec::new();
    for (i, repo) in repos.iter().enumerate() {
        let earlier: Vec<&str> = repos[..i].iter().map(|r| r.name.as_str()).collect();
        if let Some(e) = custom_repo_name_error(&repo.name, base_sections, &earlier) {
            errors.push(format!("{e}."));
        }
        if let Some(e) = custom_repo_url_error(&repo.url) {
            errors.push(format!("Custom repository '{}': {e}.", repo.name));
        }
        if needs_key(repo.signature) {
            match repo.key_fingerprint.as_deref().map(normalize_fingerprint) {
                None => errors.push(format!(
                    "Custom repository '{}' checks signatures (SigLevel {}) but has no key \
                     fingerprint. Remove it in Mirrors & Repositories and add it again with \
                     its key fingerprint, or set key_fingerprint for it in the configuration \
                     file.",
                    repo.name,
                    signature_name(repo.signature)
                )),
                Some(Err(e)) => errors.push(format!("Custom repository '{}': {e}.", repo.name)),
                Some(Ok(_)) => {}
            }
        }
    }
    errors
}

pub fn signature_name(sig: RepoSignature) -> &'static str {
    match sig {
        RepoSignature::Never => "Never",
        RepoSignature::Optional => "Optional",
        RepoSignature::Required => "Required",
    }
}

pub fn sign_option_name(opt: RepoSignOption) -> &'static str {
    match opt {
        RepoSignOption::TrustedOnly => "TrustedOnly",
        RepoSignOption::TrustAll => "TrustAll",
    }
}

/// The `SigLevel` value written for a custom repository. Every value is a pacman.conf(5)
/// keyword: `Optional` alone makes both packages and the database optional.
pub fn sig_level(sig: RepoSignature, opt: Option<RepoSignOption>) -> String {
    match (sig, opt) {
        (RepoSignature::Never, _) => "Never".into(),
        (sig, None) => signature_name(sig).into(),
        (sig, Some(opt)) => format!("{} {}", signature_name(sig), sign_option_name(opt)),
    }
}

/// Which optional sections the effective configuration enables.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RepoSelection {
    pub multilib: bool,
    pub testing: bool,
}

/// `name` when `line` is exactly the active header `[name]`.
fn active_header(line: &str) -> Option<&str> {
    let t = line.trim();
    t.strip_prefix('[')?.strip_suffix(']').map(str::trim)
}

/// `name` when `line` is a commented-out header such as `#[multilib]`.
fn commented_header(line: &str) -> Option<&str> {
    let t = line.trim_start().strip_prefix('#')?;
    active_header(t.trim_start_matches('#'))
}

/// The text of `line` without its leading comment markers.
fn uncomment(line: &str) -> String {
    line.trim_start()
        .trim_start_matches('#')
        .trim_start()
        .to_string()
}

/// The directive key of `line` (commented or not), such as `Include` for `#Include = x`.
fn directive_key(line: &str) -> Option<String> {
    let t = line.trim_start().trim_start_matches('#').trim_start();
    let (key, _) = t.split_once('=')?;
    let key = key.trim();
    (!key.is_empty() && key.chars().all(|c| c.is_ascii_alphabetic())).then(|| key.to_string())
}

const REPO_DIRECTIVES: &[&str] = &["Include", "Server", "SigLevel", "Usage", "CacheServer"];

/// The active section names of a pacman.conf, in order, `options` included.
pub fn section_names(conf: &str) -> Vec<String> {
    conf.lines()
        .filter_map(active_header)
        .map(str::to_string)
        .collect()
}

/// The repository sections (every active section except `options`), in order.
pub fn repo_names(conf: &str) -> Vec<String> {
    section_names(conf)
        .into_iter()
        .filter(|s| s != "options")
        .collect()
}

fn find_active(lines: &[String], name: &str) -> Option<usize> {
    lines.iter().position(|l| active_header(l) == Some(name))
}

fn find_commented(lines: &[String], name: &str) -> Option<usize> {
    lines.iter().position(|l| commented_header(l) == Some(name))
}

/// The first active header after `idx`.
fn next_active_after(lines: &[String], idx: usize) -> Option<usize> {
    (idx + 1..lines.len()).find(|&i| active_header(&lines[i]).is_some())
}

/// Comments out the active section starting at `header`: its header and every directive up
/// to the next active section.
fn comment_out_section(lines: &mut [String], header: usize) {
    lines[header] = format!("#{}", lines[header].trim_start());
    let end = next_active_after(lines, header).unwrap_or(lines.len());
    for line in &mut lines[header + 1..end] {
        let t = line.trim_start();
        if !t.is_empty() && !t.starts_with('#') {
            *line = format!("#{t}");
        }
    }
}

/// Enables the commented section starting at `header`: the header and its own `Include` and
/// `Server` lines (the commented directives directly below it). Commented `SigLevel` or
/// `Usage` lines stay commented. A section without any source gets the mirrorlist include.
fn uncomment_section(lines: &mut Vec<String>, header: usize) {
    lines[header] = uncomment(&lines[header]);
    let mut i = header + 1;
    let mut has_source = false;
    while i < lines.len() {
        let line = &lines[i];
        let t = line.trim_start();
        if !t.starts_with('#') || commented_header(line).is_some() {
            break;
        }
        match directive_key(line) {
            Some(k) if REPO_DIRECTIVES.contains(&k.as_str()) => {
                if k == "Include" || k == "Server" {
                    lines[i] = uncomment(line);
                    has_source = true;
                }
            }
            _ => break,
        }
        i += 1;
    }
    if !has_source {
        lines.insert(header + 1, MIRRORLIST_INCLUDE.into());
    }
}

/// Inserts a new `[name]` section with the mirrorlist include before line `at`.
fn insert_section(lines: &mut Vec<String>, at: usize, name: &str) {
    lines.splice(
        at..at,
        [
            format!("[{name}]"),
            MIRRORLIST_INCLUDE.into(),
            String::new(),
        ],
    );
}

/// Appends a new `[name]` section with the mirrorlist include at the end.
fn append_section(lines: &mut Vec<String>, name: &str) {
    if lines.last().is_some_and(|l| !l.trim().is_empty()) {
        lines.push(String::new());
    }
    lines.push(format!("[{name}]"));
    lines.push(MIRRORLIST_INCLUDE.into());
}

/// Makes `[{base}-testing]` active directly before the active `[{base}]` section.
fn enable_testing_before(lines: &mut Vec<String>, base: &str) {
    let testing = format!("{base}-testing");
    let Some(base_idx) = find_active(lines, base) else {
        // No base section to sit before: the testing section goes last, so it still wins
        // over nothing it should not.
        if find_active(lines, &testing).is_none() {
            append_section(lines, &testing);
        }
        return;
    };
    if let Some(t) = find_active(lines, &testing) {
        if t < base_idx && next_active_after(lines, t) == Some(base_idx) {
            return;
        }
        comment_out_section(lines, t);
    }
    let base_idx = find_active(lines, base).expect("commenting does not remove the base");
    let candidate = lines[..base_idx]
        .iter()
        .rposition(|l| commented_header(l) == Some(testing.as_str()))
        .filter(|&t| (t + 1..base_idx).all(|i| active_header(&lines[i]).is_none()));
    match candidate {
        Some(t) => uncomment_section(lines, t),
        None => insert_section(lines, base_idx, &testing),
    }
}

/// The effective pacman.conf: `base` (the live `/etc/pacman.conf`) with the selected
/// optional sections enabled, deselected ones that `base` has active commented out, and the
/// custom repositories appended. Only the touched lines change; comments and options stay.
///
/// Testing sections sit directly before their base section, because pacman takes a package
/// from the first repository that has it.
pub fn effective_pacman_conf(base: &str, sel: RepoSelection, custom: &[CustomRepo]) -> String {
    let mut lines: Vec<String> = base.lines().map(str::to_string).collect();

    let wanted = [
        ("multilib", sel.multilib),
        ("core-testing", sel.testing),
        ("extra-testing", sel.testing),
        ("multilib-testing", sel.testing && sel.multilib),
    ];
    for (name, on) in wanted {
        if !on {
            while let Some(idx) = find_active(&lines, name) {
                comment_out_section(&mut lines, idx);
            }
        }
    }
    if sel.multilib && find_active(&lines, "multilib").is_none() {
        match find_commented(&lines, "multilib") {
            Some(idx) => uncomment_section(&mut lines, idx),
            None => append_section(&mut lines, "multilib"),
        }
    }
    if sel.testing {
        enable_testing_before(&mut lines, "core");
        enable_testing_before(&mut lines, "extra");
        if sel.multilib {
            enable_testing_before(&mut lines, "multilib");
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    for repo in custom {
        out.push_str(&format!(
            "\n[{}]\nSigLevel = {}\nServer = {}\n",
            repo.name,
            sig_level(repo.signature, repo.sign_option),
            repo.url
        ));
    }
    out
}

/// The database directory of a pacman.conf (`DBPath` in `[options]`, default
/// `/var/lib/pacman/`).
pub fn db_path(conf: &str) -> String {
    let mut in_options = false;
    for line in conf.lines() {
        if let Some(h) = active_header(line) {
            in_options = h == "options";
            continue;
        }
        let t = line.trim();
        if in_options
            && !t.starts_with('#')
            && let Some((k, v)) = t.split_once('=')
            && k.trim() == "DBPath"
        {
            let v = v.trim();
            return if v.ends_with('/') {
                v.to_string()
            } else {
                format!("{v}/")
            };
        }
    }
    "/var/lib/pacman/".into()
}

/// What an exact lookup found for one name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageLookup {
    Package {
        repo: String,
        name: String,
        version: String,
        description: String,
    },
    Group {
        name: String,
        members: usize,
    },
    /// Not found, but the selection adds repositories the live system has no database for,
    /// so the name may well exist there. Accepted; the note says why.
    Unverified {
        note: String,
    },
    NotFound,
}

impl PackageLookup {
    pub fn is_accepted(&self) -> bool {
        !matches!(self, PackageLookup::NotFound)
    }
}

/// Runs `pacman --config <effective conf> <args>` and returns its standard output whatever
/// the exit status (a lookup of several names fails when one is missing but still prints the
/// others), or `None` when pacman could not run.
pub type PacmanQuery<'a> = dyn Fn(&[&str]) -> Option<String> + 'a;

/// Parses `pacman -Si` output (C locale) into packages keyed by name.
pub fn parse_si(stdout: &str) -> Vec<PackageLookup> {
    let mut out = Vec::new();
    for block in stdout.split("\n\n") {
        let mut repo = String::new();
        let mut name = String::new();
        let mut version = String::new();
        let mut description = String::new();
        for line in block.lines() {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            let v = v.trim().to_string();
            match k.trim() {
                "Repository" => repo = v,
                "Name" => name = v,
                "Version" => version = v,
                "Description" => description = v,
                _ => {}
            }
        }
        if !name.is_empty() {
            out.push(PackageLookup::Package {
                repo,
                name,
                version,
                description,
            });
        }
    }
    out
}

/// Parses `pacman -Sg` output (`group package` per line) into `(group, members)`.
pub fn parse_sg(stdout: &str) -> Vec<(String, usize)> {
    let mut groups: Vec<(String, usize)> = Vec::new();
    for line in stdout.lines() {
        let Some(group) = line.split_whitespace().next() else {
            continue;
        };
        match groups.iter_mut().find(|(g, _)| g == group) {
            Some((_, n)) => *n += 1,
            None => groups.push((group.to_string(), 1)),
        }
    }
    groups
}

/// Looks up each name exactly as a package, then as a group, in the effective configuration.
///
/// `unsynced` are the repositories of the effective configuration that have no database on
/// the live system (testing, custom, or multilib the host never enabled). A name found
/// nowhere is [`PackageLookup::Unverified`] when there is any, else
/// [`PackageLookup::NotFound`]. A pacman that cannot run counts as not found.
pub fn lookup_packages(
    names: &[&str],
    unsynced: &[String],
    query: &PacmanQuery,
) -> Vec<PackageLookup> {
    let names: Vec<&str> = names.iter().map(|n| n.trim()).collect();
    let mut results: Vec<Option<PackageLookup>> = vec![None; names.len()];
    let wanted: Vec<&str> = names.iter().copied().filter(|n| !n.is_empty()).collect();
    if !wanted.is_empty() {
        let mut args = vec!["-Si", "--"];
        args.extend(wanted.iter().copied());
        let found = query(&args).map(|s| parse_si(&s)).unwrap_or_default();
        for (i, n) in names.iter().enumerate() {
            results[i] = found
                .iter()
                .find(|p| matches!(p, PackageLookup::Package { name, .. } if name == n))
                .cloned();
        }
    }
    let missing: Vec<&str> = names
        .iter()
        .zip(&results)
        .filter(|(n, r)| r.is_none() && !n.is_empty())
        .map(|(n, _)| *n)
        .collect();
    if !missing.is_empty() {
        let mut args = vec!["-Sg", "--"];
        args.extend(missing.iter().copied());
        let groups = query(&args).map(|s| parse_sg(&s)).unwrap_or_default();
        for (i, n) in names.iter().enumerate() {
            if results[i].is_none()
                && let Some((g, members)) = groups.iter().find(|(g, _)| g == n)
            {
                results[i] = Some(PackageLookup::Group {
                    name: g.clone(),
                    members: *members,
                });
            }
        }
    }
    results
        .into_iter()
        .map(|r| {
            r.unwrap_or_else(|| {
                if unsynced.is_empty() {
                    PackageLookup::NotFound
                } else {
                    PackageLookup::Unverified {
                        note: format!(
                            "not found in the live system's package databases, but the live \
                             system has no database yet for {}; pacstrap will fail if it \
                             does not exist there",
                            unsynced.join(", ")
                        ),
                    }
                }
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(name: &str, sig: RepoSignature, fpr: Option<&str>) -> CustomRepo {
        CustomRepo {
            name: name.into(),
            url: "https://repo.example.org/$arch".into(),
            signature: sig,
            sign_option: None,
            key_fingerprint: fpr.map(str::to_string),
        }
    }

    #[test]
    fn optional_repo_ids_keep_their_saved_names() {
        assert_eq!(
            OptionalRepo::from_name("multilib"),
            Some(OptionalRepo::Multilib)
        );
        assert_eq!(
            OptionalRepo::from_name("testing"),
            Some(OptionalRepo::Testing)
        );
        assert_eq!(OptionalRepo::from_name("AUR"), Some(OptionalRepo::Aur));
        assert_eq!(OptionalRepo::from_name("community"), None);
        for r in OptionalRepo::ALL {
            assert_eq!(OptionalRepo::from_index(r.index()), Some(r));
            assert_eq!(OptionalRepo::from_name(r.name()), Some(r));
        }
    }

    #[test]
    fn custom_repo_names() {
        let base = vec!["options".to_string(), "core".into(), "endeavouros".into()];
        assert_eq!(custom_repo_name_error("myrepo", &base, &[]), None);
        assert_eq!(custom_repo_name_error("my_repo.v2-x", &base, &[]), None);
        for bad in [
            "",
            "-x",
            ".x",
            "has space",
            "a]b",
            "a/b",
            "options",
            "core",
            "Extra",
            "multilib-testing",
            "core-staging",
            "kde-unstable",
            "community",
            "testing",
            "endeavouros",
        ] {
            assert!(custom_repo_name_error(bad, &base, &[]).is_some(), "{bad:?}");
        }
        assert!(custom_repo_name_error("dup", &base, &["dup"]).is_some());
    }

    #[test]
    fn custom_repo_urls() {
        for ok in [
            "https://repo.example.org/$repo/os/$arch",
            "http://127.0.0.1:8080/repo",
            "ftp://mirror.example/x",
            "https://user@host.example/x",
            "http://[::1]:8000/x",
        ] {
            assert_eq!(custom_repo_url_error(ok), None, "{ok}");
        }
        for bad in [
            "",
            "file:///srv/repo",
            "FILE:///srv/repo",
            "repo.example.org",
            "https://",
            "https:///path",
            "https://host/a b",
            "https://host/a\tb",
            "https://host/a#b",
            "https://host/a\nServer = http://evil",
            "https://a https://b",
            "gopher://host",
        ] {
            assert!(custom_repo_url_error(bad).is_some(), "{bad:?}");
        }
    }

    #[test]
    fn fingerprints_are_normalised() {
        assert_eq!(
            normalize_fingerprint("abcd 1234 ABCD 1234 abcd  1234 ABCD 1234 abcd 1234"),
            Ok("ABCD1234ABCD1234ABCD1234ABCD1234ABCD1234".into())
        );
        assert!(normalize_fingerprint("ABCD1234").is_err());
        assert!(normalize_fingerprint(&"G".repeat(40)).is_err());
        assert!(normalize_fingerprint(&"A".repeat(41)).is_err());
    }

    #[test]
    fn signed_custom_repos_need_a_fingerprint() {
        let base = vec!["core".to_string()];
        assert!(custom_repos_errors(&[repo("a", RepoSignature::Never, None)], &base).is_empty());
        for sig in [RepoSignature::Optional, RepoSignature::Required] {
            let errs = custom_repos_errors(&[repo("a", sig, None)], &base);
            assert_eq!(errs.len(), 1, "{errs:?}");
            assert!(errs[0].contains("no key fingerprint"), "{errs:?}");
            assert!(errs[0].contains("Mirrors & Repositories"), "{errs:?}");
            assert!(
                custom_repos_errors(&[repo("a", sig, Some(&"0a".repeat(20)))], &base).is_empty()
            );
            assert!(!custom_repos_errors(&[repo("a", sig, Some("123"))], &base).is_empty());
        }
        let dup = custom_repos_errors(
            &[
                repo("a", RepoSignature::Never, None),
                repo("a", RepoSignature::Never, None),
            ],
            &base,
        );
        assert_eq!(dup.len(), 1, "{dup:?}");
    }

    #[test]
    fn sig_levels_are_pacman_keywords() {
        use RepoSignOption::*;
        use RepoSignature::*;
        assert_eq!(sig_level(Never, None), "Never");
        assert_eq!(sig_level(Never, Some(TrustAll)), "Never");
        assert_eq!(sig_level(Optional, None), "Optional");
        assert_eq!(
            sig_level(Optional, Some(TrustedOnly)),
            "Optional TrustedOnly"
        );
        assert_eq!(sig_level(Optional, Some(TrustAll)), "Optional TrustAll");
        assert_eq!(sig_level(Required, None), "Required");
        assert_eq!(sig_level(Required, Some(TrustAll)), "Required TrustAll");
    }

    const SI: &str = "Repository      : extra\n\
Name            : gtk+3\n\
Version         : 1:3.24.52-2\n\
Description     : GObject-based: GUI toolkit\n\
Architecture    : x86_64\n\
\n\
Repository      : core\n\
Name            : base\n\
Version         : 3-2\n\
Description     : Minimal package set\n\
\n";

    fn fake(args: &[&str]) -> Option<String> {
        match args.first() {
            Some(&"-Si") => Some(SI.into()),
            Some(&"-Sg") => Some(
                args[2..]
                    .iter()
                    .filter(|g| **g == "xfce4")
                    .flat_map(|g| [format!("{g} exo"), format!("{g} thunar")])
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => None,
        }
    }

    #[test]
    fn lookups_are_exact_and_find_groups() {
        let got = lookup_packages(&["gtk+3", "xfce4", "gtk", "base"], &[], &fake);
        assert_eq!(
            got[0],
            PackageLookup::Package {
                repo: "extra".into(),
                name: "gtk+3".into(),
                version: "1:3.24.52-2".into(),
                description: "GObject-based: GUI toolkit".into(),
            }
        );
        assert_eq!(
            got[1],
            PackageLookup::Group {
                name: "xfce4".into(),
                members: 2
            }
        );
        assert_eq!(got[2], PackageLookup::NotFound, "no prefix or regex match");
        assert!(matches!(&got[3], PackageLookup::Package { repo, .. } if repo == "core"));
    }

    #[test]
    fn unknown_names_are_accepted_only_with_unsynced_repositories() {
        let got = lookup_packages(&["nothere"], &["myrepo".into()], &fake);
        match &got[0] {
            PackageLookup::Unverified { note } => assert!(note.contains("myrepo"), "{note}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            lookup_packages(&["nothere"], &[], &fake)[0],
            PackageLookup::NotFound
        );
        assert_eq!(
            lookup_packages(&["x"], &[], &|_| None)[0],
            PackageLookup::NotFound
        );
    }

    #[test]
    fn db_path_comes_from_options() {
        assert_eq!(
            db_path("[options]\n#DBPath = /x\n[core]\n"),
            "/var/lib/pacman/"
        );
        assert_eq!(db_path("[options]\nDBPath = /srv/db\n"), "/srv/db/");
        assert_eq!(db_path("[core]\nDBPath = /no\n"), "/var/lib/pacman/");
    }
}
