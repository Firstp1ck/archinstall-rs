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
    pub fn host_pacman_conf(&self) -> Result<String, String> {
        if let Some(o) = &self.pacman_host_override {
            return Ok(o.pacman_conf.clone());
        }
        std::fs::read_to_string("/etc/pacman.conf")
            .map_err(|e| format!("cannot read /etc/pacman.conf: {e}"))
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

    /// Sections of the live `/etc/pacman.conf`, which custom repositories may not reuse.
    /// Empty when it cannot be read; the install gate reports that separately.
    pub fn host_pacman_sections(&self) -> Vec<String> {
        self.host_pacman_conf()
            .map(|c| repos::section_names(&c))
            .unwrap_or_default()
    }

    /// Install-gate problems with the repositories: an unreadable live configuration and
    /// every custom repository rule.
    pub fn repository_errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        match self.host_pacman_conf() {
            Err(e) => errors.push(format!("Mirrors & Repositories: {e}.")),
            Ok(conf) => {
                let sections = repos::section_names(&conf);
                errors.extend(repos::custom_repos_errors(&self.custom_repos, &sections));
            }
        }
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
        let effective = match self.effective_pacman_conf() {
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
        // Unit tests never run the host's pacman; they set `pacman_host_override`.
        if cfg!(test) {
            panic!("lookup_packages would run the host's pacman in a unit test");
        }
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
            let out = Command::new("pacman")
                .arg("--config")
                .arg(&conf_path)
                .args(args)
                .env("LC_ALL", "C")
                .output()
                .ok()?;
            Some(String::from_utf8_lossy(&out.stdout).into_owned())
        })
    }

    pub fn lookup_package(&self, name: &str) -> PackageLookup {
        self.lookup_packages(&[name])
            .pop()
            .unwrap_or(PackageLookup::NotFound)
    }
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
