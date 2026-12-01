//! A fake live system for pacman lookups, so tests never run the host's pacman. Included
//! with `#[path]` by the test crates that need it.
/// The stock Arch Linux `/etc/pacman.conf` (multilib and testing commented out).
pub const ARCH_PACMAN_CONF: &str = include_str!("../fixtures/pacman.conf");

/// `pacman -Si` output (C locale) for the packages the fake live system knows.
const FAKE_SI: &[(&str, &str, &str)] = &[
    ("base", "core", "3-2"),
    ("linux", "core", "6.18.1.arch1-1"),
    ("gtk+3", "extra", "1:3.24.52-2"),
];

/// A live system with the stock configuration and synced `core`/`extra` databases. `-Si`
/// knows [`FAKE_SI`]; `-Sg` knows the group `xfce4`; a package `custom-only` exists only when
/// the effective configuration has a `[vmhrepo]` section.
pub fn fake_pacman_host() -> archinstall_rs::app::repos::PacmanHostOverride {
    archinstall_rs::app::repos::PacmanHostOverride {
        pacman_conf: ARCH_PACMAN_CONF.into(),
        synced_dbs: vec!["core".into(), "extra".into()],
        query: fake_pacman_query,
    }
}

fn fake_pacman_query(conf: &str, args: &[&str]) -> Option<String> {
    let names = args.get(2..).unwrap_or_default();
    let mut out = String::new();
    match args.first() {
        Some(&"-Si") => {
            let custom = conf.contains("\n[vmhrepo]\n");
            for n in names {
                let hit = FAKE_SI
                    .iter()
                    .find(|(p, _, _)| p == n)
                    .map(|(p, r, v)| (*p, *r, *v))
                    .or_else(|| (custom && *n == "custom-only").then_some((*n, "vmhrepo", "1-1")));
                if let Some((p, r, v)) = hit {
                    out.push_str(&format!(
                        "Repository      : {r}\nName            : {p}\nVersion         : {v}\nDescription     : {p} package\n\n"
                    ));
                }
            }
        }
        Some(&"-Sg") => {
            for n in names.iter().filter(|n| **n == "xfce4") {
                out.push_str(&format!("{n} exo\n{n} thunar\n{n} xfwm4\n"));
            }
        }
        _ => return None,
    }
    Some(out)
}
