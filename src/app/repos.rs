//! The live system's side of the repository rules in [`crate::core::repos`]: reading its
//! `/etc/pacman.conf`, building the effective configuration from the selection, and package
//! lookups that read (never refresh) its package databases.

use super::AppState;
use crate::core::repos::{self, OptionalRepo, PackageLookup, RepoSelection};
use std::io::Write;
use std::process::Command;

/// Stand-in for the live system's pacman in tests.
#[derive(Clone)]
pub struct PacmanHostOverride {
    /// Text of the live `/etc/pacman.conf`.
    pub pacman_conf: String,
    /// Repositories whose sync database exists on the live system.
    pub synced_dbs: Vec<String>,
    /// Answers `pacman --config <effective> <args>`: receives the effective configuration's
    /// text and the arguments, returns standard output (`None`: pacman could not run).
    pub query: fn(&str, &[&str]) -> Option<String>,
}

impl AppState {
    pub fn aur_selected(&self) -> bool {
        self.optional_repos.contains(&OptionalRepo::Aur)
    }

    pub fn repo_selection(&self) -> RepoSelection {
        RepoSelection {
            multilib: self.optional_repos.contains(&OptionalRepo::Multilib),
            testing: self.optional_repos.contains(&OptionalRepo::Testing),
        }
    }

    /// Selected optional repository names in popup order.
    pub fn optional_repo_names(&self) -> Vec<&'static str> {
        self.optional_repos.iter().map(|r| r.name()).collect()
    }

    /// Text of the live system's `/etc/pacman.conf`.
    ///
    /// A dry run on a host without that file (a development machine that is not Arch) uses
    /// [`repos::BUILTIN_STOCK_PACMAN_CONF`]; the dry-run output says so. A live install fails
    /// closed instead: its repositories must be the live system's.
    pub fn host_pacman_conf(&self) -> Result<String, String> {
        if let Some(o) = &self.pacman_host_override {
            return Ok(o.pacman_conf.clone());
        }
        assert!(
            !in_test_binary(),
            "a test would read the host's /etc/pacman.conf; set pacman_host_override"
        );
        read_host_pacman_conf(std::path::Path::new(HOST_PACMAN_CONF), self.dry_run)
            .map(|(text, _)| text)
    }

    /// Whether [`Self::host_pacman_conf`] returns the built-in stock configuration.
    pub fn host_pacman_conf_is_builtin(&self) -> bool {
        self.pacman_host_override.is_none()
            && !in_test_binary()
            && read_host_pacman_conf(std::path::Path::new(HOST_PACMAN_CONF), self.dry_run)
                .is_ok_and(|(_, builtin)| builtin)
    }

    /// The effective pacman.conf for the current selection (see [`repos`]).
    pub fn effective_pacman_conf(&self) -> Result<String, String> {
        let base = self.host_pacman_conf()?;
        Ok(repos::effective_pacman_conf(
            &base,
            self.repo_selection(),
            &self.custom_repos,
        ))
    }

    /// The effective configuration package lookups use: like [`Self::effective_pacman_conf`],
    /// but only with the custom repositories that pass validation. The install gate refuses
    /// the others, but lookups run before it, and a hand-edited name or URL with a newline
    /// would otherwise add directives to the file pacman reads.
    fn lookup_pacman_conf(&self) -> Result<String, String> {
        let base = self.host_pacman_conf()?;
        Ok(repos::effective_pacman_conf(
            &base,
            self.repo_selection(),
            &repos::valid_custom_repos(&self.custom_repos),
        ))
    }

    /// Unofficial sections of the live configuration that the effective configuration
    /// disables (see [`repos::disabled_live_sections`]), except those the user added back as
    /// custom repositories. Empty when the live configuration cannot be read.
    pub fn disabled_live_sections(&self) -> Vec<String> {
        let Ok(base) = self.host_pacman_conf() else {
            return Vec::new();
        };
        repos::disabled_live_sections(&base)
            .into_iter()
            .filter(|s| !self.custom_repos.iter().any(|r| &r.name == s))
            .collect()
    }

    /// Install-gate problems with the repositories: an unreadable live configuration and
    /// every custom repository rule.
    pub fn repository_errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        if let Err(e) = self.host_pacman_conf() {
            errors.push(format!("Mirrors & Repositories: {e}."));
        }
        errors.extend(repos::custom_repos_errors(&self.custom_repos));
        errors
    }

    fn synced_dbs(&self, effective: &str) -> Vec<String> {
        if let Some(o) = &self.pacman_host_override {
            return o.synced_dbs.clone();
        }
        let sync = format!("{}sync", repos::db_path(effective));
        repos::repo_names(effective)
            .into_iter()
            .filter(|r| std::path::Path::new(&format!("{sync}/{r}.db")).exists())
            .collect()
    }

    /// Exact lookups of `names` in the effective configuration, reading the live system's
    /// databases. Writes only a private temporary copy of the configuration, which it removes.
    pub fn lookup_packages(&self, names: &[&str]) -> Vec<PackageLookup> {
        let effective = match self.lookup_pacman_conf() {
            Ok(c) => c,
            Err(e) => {
                self.debug_log(&format!("lookup_packages: {e}"));
                return vec![PackageLookup::NotFound; names.len()];
            }
        };
        let synced = self.synced_dbs(&effective);
        let unsynced: Vec<String> = repos::repo_names(&effective)
            .into_iter()
            .filter(|r| !synced.contains(r))
            .collect();
        if let Some(o) = &self.pacman_host_override {
            let query = o.query;
            return repos::lookup_packages(names, &unsynced, &|args| query(&effective, args));
        }
        // Tests never run the host's pacman; they set `pacman_host_override`.
        assert!(
            !in_test_binary(),
            "lookup_packages would run the host's pacman in a test"
        );
        self.lookup_with_host_pacman(names, &effective, &unsynced)
    }

    fn lookup_with_host_pacman(
        &self,
        names: &[&str],
        effective: &str,
        unsynced: &[String],
    ) -> Vec<PackageLookup> {
        let file = match PrivateTempFile::create(effective) {
            Ok(f) => f,
            Err(e) => {
                self.debug_log(&format!("lookup_packages: temporary config: {e}"));
                return vec![PackageLookup::NotFound; names.len()];
            }
        };
        let conf_path = file.path.to_string_lossy().into_owned();
        repos::lookup_packages(names, unsynced, &|args| {
            let out = match Command::new("pacman")
                .arg("--config")
                .arg(&conf_path)
                .args(args)
                .env("LC_ALL", "C")
                .output()
            {
                Ok(out) => out,
                Err(e) => {
                    self.debug_log(&format!("lookup_packages: cannot run pacman: {e}"));
                    return None;
                }
            };
            // A lookup of several names exits non-zero when one is missing, so the status
            // alone is no failure; stderr says whether pacman also rejected the configuration.
            if !out.status.success() {
                self.debug_log(&format!(
                    "lookup_packages: pacman {} exited with {}: {}",
                    args.first().copied().unwrap_or_default(),
                    out.status,
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            Some(String::from_utf8_lossy(&out.stdout).into_owned())
        })
    }

    pub fn lookup_package(&self, name: &str) -> PackageLookup {
        self.lookup_packages(&[name])
            .pop()
            .unwrap_or(PackageLookup::NotFound)
    }
}

const HOST_PACMAN_CONF: &str = "/etc/pacman.conf";

/// Reads the live configuration at `path`; `true` with the built-in stock configuration when
/// a dry run finds no file there.
fn read_host_pacman_conf(path: &std::path::Path, dry_run: bool) -> Result<(String, bool), String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok((text, false)),
        Err(e) if dry_run && e.kind() == std::io::ErrorKind::NotFound => {
            Ok((repos::BUILTIN_STOCK_PACMAN_CONF.to_string(), true))
        }
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Whether this process is a test binary. `cfg!(test)` covers unit tests only: integration
/// tests link the library built without it. Cargo names every test executable, unit and
/// integration, `<target>-<16 hex digit hash>` (in `deps/` or, with the newer build-dir
/// layout, `build/<package>/<hash>/out/`), while the installer binary is plain
/// `archinstall-rs`, so the file name tells them apart. A test binary copied and renamed
/// without the hash would not be caught. The file-name check runs only in debug builds: a
/// release installer that a packager or user names `something-<16 hex>` must never panic,
/// and `cargo test` builds debug unless asked otherwise.
fn in_test_binary() -> bool {
    cfg!(test)
        || (cfg!(debug_assertions)
            && std::env::current_exe()
                .ok()
                .and_then(|exe| exe.file_name()?.to_str().map(is_cargo_test_name))
                .unwrap_or(false))
}

fn is_cargo_test_name(file_name: &str) -> bool {
    file_name.rsplit_once('-').is_some_and(|(stem, hash)| {
        !stem.is_empty() && hash.len() == 16 && hash.chars().all(|c| c.is_ascii_hexdigit())
    })
}

/// A live system for unit tests: core and extra active and synced, multilib and testing
/// commented out, and a pacman that knows no package.
#[cfg(test)]
pub(crate) fn test_pacman_host() -> PacmanHostOverride {
    PacmanHostOverride {
        pacman_conf: "[options]\nArchitecture = auto\n\n#[core-testing]\n#Include = /etc/pacman.d/mirrorlist\n\n[core]\nInclude = /etc/pacman.d/mirrorlist\n\n#[extra-testing]\n#Include = /etc/pacman.d/mirrorlist\n\n[extra]\nInclude = /etc/pacman.d/mirrorlist\n\n#[multilib-testing]\n#Include = /etc/pacman.d/mirrorlist\n\n#[multilib]\n#Include = /etc/pacman.d/mirrorlist\n".into(),
        synced_dbs: vec!["core".into(), "extra".into()],
        query: |_, _| Some(String::new()),
    }
}

/// A file only the current user can read, removed when dropped.
struct PrivateTempFile {
    path: std::path::PathBuf,
}

impl PrivateTempFile {
    fn create(content: &str) -> std::io::Result<Self> {
        let dir = std::env::temp_dir();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for attempt in 0..16u32 {
            let path = dir.join(format!(
                "archinstall-rs-pacman-{}-{stamp}-{attempt}.conf",
                std::process::id()
            ));
            // create_new refuses an existing path or symlink, so nothing planted is followed.
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(&path) {
                Ok(mut f) => {
                    let file = Self { path };
                    f.write_all(content.as_bytes())?;
                    return Ok(file);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::other("no free temporary file name"))
    }
}

impl Drop for PrivateTempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dry_run_without_a_live_configuration_uses_the_builtin_stock_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("pacman.conf");
        assert_eq!(
            read_host_pacman_conf(&missing, true),
            Ok((repos::BUILTIN_STOCK_PACMAN_CONF.to_string(), true))
        );
        let live = read_host_pacman_conf(&missing, false).expect_err("a live install fails");
        assert!(live.contains("cannot read"), "{live}");
        std::fs::write(&missing, "[options]\n").unwrap();
        assert_eq!(
            read_host_pacman_conf(&missing, true),
            Ok(("[options]\n".to_string(), false))
        );
        assert_eq!(
            repos::repo_names(repos::BUILTIN_STOCK_PACMAN_CONF),
            ["core", "extra"]
        );
    }

    #[test]
    fn test_binaries_are_recognised_by_their_hash_suffix() {
        assert!(is_cargo_test_name("repos-4aa1392715f96ecd"));
        assert!(is_cargo_test_name("archinstall_rs-40e0995ebc8c1db0"));
        assert!(!is_cargo_test_name("archinstall-rs"));
        assert!(!is_cargo_test_name("archinstall-rs-0.1"));
        assert!(in_test_binary());
    }

    #[test]
    #[should_panic(expected = "set pacman_host_override")]
    fn a_unit_test_without_the_override_fails_instead_of_reading_the_host() {
        let _ = AppState::new(true).host_pacman_conf();
    }
}
