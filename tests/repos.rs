//! F32: one effective pacman.conf, optional repository IDs, custom repository rules and exact
//! package lookups. Generated configurations are parsed by the real `pacman-conf`.

use ai::core::repos::{self, OptionalRepo, PackageLookup, RepoSelection};
use ai::core::types::{CustomRepo, PopupKind, RepoSignOption, RepoSignature, Screen};
use archinstall_rs as ai;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

#[path = "support/pacman.rs"]
mod pacman_support;
use pacman_support::{ARCH_PACMAN_CONF, fake_pacman_host};

const FPR: &str = "0123456789ABCDEF0123456789ABCDEF01234567";

fn custom(name: &str, sig: RepoSignature, opt: Option<RepoSignOption>) -> CustomRepo {
    CustomRepo {
        name: name.into(),
        url: "https://repo.example.org/$repo/$arch".into(),
        signature: sig,
        sign_option: opt,
        key_fingerprint: repos::needs_key(sig).then(|| FPR.to_string()),
    }
}

/// What the real `pacman-conf` makes of `conf`: the repository order and each repository's
/// directives. `Include = /etc/pacman.d/mirrorlist` is pointed at a private mirrorlist so the
/// result does not depend on the host.
struct Parsed {
    repos: Vec<String>,
    dir: tempfile::TempDir,
}

fn pacman_conf(conf: &str) -> Parsed {
    let dir = tempfile::tempdir().expect("tempdir");
    let mirrorlist = dir.path().join("mirrorlist");
    std::fs::write(
        &mirrorlist,
        "Server = https://mirror.example/$repo/os/$arch\n",
    )
    .unwrap();
    let text = conf.replace("/etc/pacman.d/mirrorlist", mirrorlist.to_str().unwrap());
    std::fs::write(dir.path().join("pacman.conf"), text).unwrap();
    let parsed = Parsed {
        repos: Vec::new(),
        dir,
    };
    let out = parsed.run(&["--repo-list"]);
    Parsed {
        repos: out.lines().map(str::to_string).collect(),
        ..parsed
    }
}

impl Parsed {
    fn run(&self, args: &[&str]) -> String {
        let out = std::process::Command::new("pacman-conf")
            .arg("--config")
            .arg(self.dir.path().join("pacman.conf"))
            .args(args)
            .output()
            .expect("pacman-conf must be installed (pacman package) to run these tests");
        assert!(
            out.status.success(),
            "pacman-conf {args:?} rejected the generated configuration: {}\n{}",
            String::from_utf8_lossy(&out.stderr),
            std::fs::read_to_string(self.dir.path().join("pacman.conf")).unwrap()
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn sig_levels(&self, repo: &str) -> Vec<String> {
        self.run(&["--repo", repo])
            .lines()
            .filter_map(|l| l.strip_prefix("SigLevel = "))
            .map(str::to_string)
            .collect()
    }
}

fn effective(base: &str, multilib: bool, testing: bool, custom: &[CustomRepo]) -> String {
    repos::effective_pacman_conf(base, RepoSelection { multilib, testing }, custom)
}

#[test]
fn every_sig_level_and_sign_option_is_valid_for_pacman() {
    use RepoSignOption::*;
    use RepoSignature::*;
    for (sig, opt, want) in [
        (Never, None, &["PackageNever", "DatabaseNever"][..]),
        (Optional, None, &["PackageOptional", "DatabaseOptional"][..]),
        (
            Optional,
            Some(TrustedOnly),
            &["PackageOptional", "PackageTrustedOnly", "DatabaseOptional"][..],
        ),
        (
            Optional,
            Some(TrustAll),
            &["PackageOptional", "PackageTrustAll", "DatabaseTrustAll"][..],
        ),
        (Required, None, &["PackageRequired", "DatabaseRequired"][..]),
        (
            Required,
            Some(TrustedOnly),
            &["PackageRequired", "PackageTrustedOnly"][..],
        ),
        (
            Required,
            Some(TrustAll),
            &["PackageRequired", "PackageTrustAll", "DatabaseRequired"][..],
        ),
    ] {
        let conf = effective(ARCH_PACMAN_CONF, true, false, &[custom("myrepo", sig, opt)]);
        let parsed = pacman_conf(&conf);
        assert_eq!(parsed.repos, ["core", "extra", "multilib", "myrepo"]);
        let levels = parsed.sig_levels("myrepo");
        for w in want {
            assert!(levels.iter().any(|l| l == w), "{sig:?} {opt:?}: {levels:?}");
        }
        assert!(
            parsed
                .run(&["--repo", "myrepo"])
                .contains("Server = https://repo.example.org/myrepo/"),
            "$repo is expanded for the custom server"
        );
    }
}

#[test]
fn testing_sections_sit_directly_before_their_base_section() {
    for (multilib, testing, want) in [
        (false, false, &["core", "extra"][..]),
        (true, false, &["core", "extra", "multilib"][..]),
        (
            false,
            true,
            &["core-testing", "core", "extra-testing", "extra"][..],
        ),
        (
            true,
            true,
            &[
                "core-testing",
                "core",
                "extra-testing",
                "extra",
                "multilib-testing",
                "multilib",
            ][..],
        ),
    ] {
        let conf = effective(ARCH_PACMAN_CONF, multilib, testing, &[]);
        assert_eq!(
            pacman_conf(&conf).repos,
            want,
            "multilib={multilib} testing={testing}\n{conf}"
        );
        // The legacy names of the pre-2023 layout are never enabled.
        assert!(!conf.contains("\n[testing]"), "{conf}");
        assert!(!conf.contains("\n[community-testing]"), "{conf}");
    }
}

#[test]
fn sections_active_on_the_live_system_but_not_selected_are_disabled() {
    let host = effective(ARCH_PACMAN_CONF, true, true, &[]);
    assert_eq!(pacman_conf(&host).repos.len(), 6, "{host}");
    let conf = effective(&host, false, false, &[]);
    assert_eq!(pacman_conf(&conf).repos, ["core", "extra"], "{conf}");
    let conf = effective(&host, true, false, &[]);
    assert_eq!(
        pacman_conf(&conf).repos,
        ["core", "extra", "multilib"],
        "{conf}"
    );
    let conf = effective(&host, false, true, &[]);
    assert_eq!(
        pacman_conf(&conf).repos,
        ["core-testing", "core", "extra-testing", "extra"],
        "{conf}"
    );
}

#[test]
fn only_the_header_and_its_sources_are_uncommented() {
    let base = ARCH_PACMAN_CONF.replace(
        "#[multilib]\n#Include = /etc/pacman.d/mirrorlist\n",
        "#[multilib]\n#SigLevel = PackageRequired\n#Include = /etc/pacman.d/mirrorlist\n",
    );
    let conf = effective(&base, true, false, &[]);
    assert!(
        conf.contains("[multilib]\n#SigLevel = PackageRequired\nInclude = "),
        "{conf}"
    );
    // The commented example repository and the comment prose stay as they are.
    assert!(
        conf.contains(
            "#[custom]\n#SigLevel = Optional TrustAll\n#Server = file:///home/custompkgs"
        )
    );
    assert!(conf.contains("#       [repo-name]"));
    assert_eq!(pacman_conf(&conf).repos, ["core", "extra", "multilib"]);
}

#[test]
fn missing_or_misplaced_sections_are_added_in_the_right_place() {
    // A live system without the commented templates, with core-testing after core and an
    // extra unofficial repository first (disabled: see the EndeavourOS test).
    let base = "[options]\nArchitecture = auto\n\n[vendor]\nServer = https://vendor.example/$arch\n\n\
                [core]\nInclude = /etc/pacman.d/mirrorlist\n\n[core-testing]\nInclude = /etc/pacman.d/mirrorlist\n\n\
                [extra]\nInclude = /etc/pacman.d/mirrorlist\n";
    let conf = effective(
        base,
        true,
        true,
        &[custom("mine", RepoSignature::Never, None)],
    );
    assert_eq!(
        pacman_conf(&conf).repos,
        [
            "core-testing",
            "core",
            "extra-testing",
            "extra",
            "multilib-testing",
            "multilib",
            "mine"
        ],
        "{conf}"
    );
    let conf = effective(base, false, false, &[]);
    assert_eq!(pacman_conf(&conf).repos, ["core", "extra"], "{conf}");
    assert!(conf.contains("#[vendor]\n#Server = https://vendor.example/$arch"));
}

/// An EndeavourOS live system: its repository lives in an `Include` file the installed system
/// does not have.
fn endeavouros_conf() -> String {
    ARCH_PACMAN_CONF.replace(
        "[core]\n",
        "[endeavouros]\nSigLevel = PackageRequired\nInclude = /etc/pacman.d/endeavouros-mirrorlist\n\n[core]\n",
    )
}

#[test]
fn foreign_live_repositories_are_disabled_for_install_and_target() {
    let base = endeavouros_conf();
    assert!(repos::section_names(&base).contains(&"endeavouros".to_string()));
    // pacman-conf refuses the file while the section is active (its Include does not exist in
    // the test), so parsing it at all shows the section is gone.
    let conf = effective(&base, true, false, &[]);
    assert_eq!(
        pacman_conf(&conf).repos,
        ["core", "extra", "multilib"],
        "{conf}"
    );
    assert!(
        conf.contains(
            "#[endeavouros]\n#SigLevel = PackageRequired\n#Include = /etc/pacman.d/endeavouros-mirrorlist"
        ),
        "{conf}"
    );
    // The stock file has none.
    assert!(repos::disabled_live_sections(ARCH_PACMAN_CONF).is_empty());
}

#[test]
fn the_mirrors_screen_names_the_disabled_live_repositories() {
    let mut app = on_mirrors_screen();
    let mut host = fake_pacman_host();
    host.pacman_conf = endeavouros_conf();
    app.pacman_host_override = Some(host);
    assert_eq!(app.disabled_live_sections(), ["endeavouros"]);
    let text = screen(&mut app);
    assert!(text.contains("Disabled live repositories"), "{text}");
    assert!(text.contains("endeavouros"), "{text}");

    // Added back as a custom repository, it is no longer reported as disabled.
    app.custom_repos
        .push(custom("endeavouros", RepoSignature::Never, None));
    assert!(
        app.repository_errors().is_empty(),
        "{:?}",
        app.repository_errors()
    );
    assert!(app.disabled_live_sections().is_empty());
    assert!(!screen(&mut app).contains("Disabled live repositories"));

    app.pacman_host_override = Some(fake_pacman_host());
    assert!(!screen(&mut app).contains("Disabled live repositories"));
}

#[test]
fn header_like_prose_in_options_does_not_split_options() {
    let base = ARCH_PACMAN_CONF.replace(
        "[options]\n",
        "[options]\n# Steam and Wine need 32-bit libraries from\n# [multilib]\n",
    );
    let conf = effective(&base, true, false, &[]);
    let parsed = pacman_conf(&conf);
    assert_eq!(parsed.repos, ["core", "extra", "multilib"], "{conf}");
    assert!(conf.contains("# [multilib]\n"), "{conf}");
    // HoldPkg is an [options] directive below the prose; it still belongs to [options].
    assert_eq!(parsed.run(&["HoldPkg"]).trim(), "pacman\nglibc", "{conf}");
}

#[test]
fn doubly_commented_directives_stay_disabled_for_pacman() {
    let base = ARCH_PACMAN_CONF.replace(
        "#[multilib]\n#Include = /etc/pacman.d/mirrorlist\n",
        "#[multilib]\n##Server = https://retired.example/$repo/os/$arch\n#Include = /etc/pacman.d/mirrorlist\n",
    );
    let conf = effective(&base, true, false, &[]);
    let servers = pacman_conf(&conf).run(&["--repo", "multilib", "Server"]);
    assert!(!servers.contains("retired.example"), "{servers}");
    assert!(servers.contains("mirror.example"), "{servers}");
}

#[test]
fn duplicate_live_testing_sections_become_one() {
    let base = ARCH_PACMAN_CONF.replace(
        "[extra]\n",
        "[core-testing]\nInclude = /etc/pacman.d/mirrorlist\n\n[extra]\n",
    );
    let base = base.replace("#[core-testing]\n#Include", "[core-testing]\nInclude");
    assert_eq!(
        repos::section_names(&base)
            .iter()
            .filter(|s| *s == "core-testing")
            .count(),
        2
    );
    let conf = effective(&base, false, true, &[]);
    assert_eq!(
        pacman_conf(&conf).repos,
        ["core-testing", "core", "extra-testing", "extra"],
        "{conf}"
    );
}

#[test]
fn local_cannot_be_a_custom_repository() {
    let mut app = on_mirrors_screen();
    press(&mut app, KeyCode::Enter);
    type_str(&mut app, "local");
    press(&mut app, KeyCode::Enter);
    assert!(info_text(&app).contains("reserved"), "{}", info_text(&app));
    let mut loaded = state();
    loaded
        .custom_repos
        .push(custom("local", RepoSignature::Never, None));
    assert!(
        loaded
            .repository_errors()
            .iter()
            .any(|e| e.contains("'local'")),
        "{:?}",
        loaded.repository_errors()
    );
}

/// `-Si` knows `probe` unless the configuration pacman reads holds the injected section.
fn injection_sensitive_query(conf: &str, args: &[&str]) -> Option<String> {
    if args.first() == Some(&"-Si") && !conf.contains("[evil]") {
        return Some(
            "Repository      : extra\nName            : probe\nVersion         : 1-1\nDescription     : x\n\n"
                .into(),
        );
    }
    Some(String::new())
}

#[test]
fn lookups_leave_out_custom_repositories_that_fail_validation() {
    let mut app = state();
    let mut host = fake_pacman_host();
    host.query = injection_sensitive_query;
    app.pacman_host_override = Some(host);
    let mut injected = custom("inj", RepoSignature::Never, None);
    injected.url = "https://repo.example.org/x\n[evil]\nServer = https://evil.example".into();
    app.custom_repos.push(injected);
    assert!(
        !app.repository_errors().is_empty(),
        "the gate still refuses it"
    );
    assert!(
        matches!(app.lookup_package("probe"), PackageLookup::Package { .. }),
        "the lookup configuration has no [evil] section"
    );
}

#[test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "the test-binary guard runs only in debug builds"
)]
#[should_panic(expected = "set pacman_host_override")]
fn an_integration_test_without_the_override_fails_instead_of_reading_the_host() {
    let _ = ai::app::AppState::new(true).host_pacman_conf();
}

/// A dry-run state on the fake live system with everything the install gate needs.
fn state() -> ai::app::AppState {
    let mut state = ai::app::AppState::new(true);
    state.pacman_host_override = Some(fake_pacman_host());
    state
}

fn no_storage() -> ai::core::storage::StoragePlan {
    ai::core::storage::StoragePlan {
        devices: vec![],
        mounts: vec![],
        mode: ai::core::storage::StorageMode::Automatic,
        stacks: vec![],
        existing_luks: vec![],
    }
}

#[test]
fn every_host_package_command_uses_the_effective_configuration() {
    let mut state = state();
    state.dry_run = false;
    state.optional_repos.insert(OptionalRepo::Testing);
    state.custom_repos.push(custom(
        "signedrepo",
        RepoSignature::Required,
        Some(RepoSignOption::TrustedOnly),
    ));
    state
        .custom_repos
        .push(custom("plainrepo", RepoSignature::Never, None));

    let pre_cmds = ai::core::services::system::SystemService::build_pre_install_plan(&state);
    let pre: Vec<String> = pre_cmds
        .iter()
        .map(|c| {
            c.as_shell()
                .expect("pre-install steps are shell steps")
                .to_string()
        })
        .collect();
    assert!(
        pre[0].starts_with("install -d -m 0700 /run/archinstall-rs && printf '%s' '"),
        "{pre:#?}"
    );
    assert!(
        pre[0]
            .ends_with("mv -f /run/archinstall-rs/pacman.conf.tmp /run/archinstall-rs/pacman.conf")
    );
    let written = state.effective_pacman_conf().unwrap();
    assert_eq!(
        pre_cmds[0].for_log(),
        format!(
            "write /run/archinstall-rs/pacman.conf ({} lines)",
            written.lines().count()
        ),
        "the install log pane gets a label, not the whole file"
    );
    assert!(pre_cmds[0].for_full_log().contains("[signedrepo]"));
    assert!(
        written.contains("\n[core-testing]\nInclude = "),
        "{written}"
    );
    assert!(written.contains("\n[signedrepo]\nSigLevel = Required TrustedOnly\n"));
    assert!(
        pre[0].contains(&written.replace('\'', "'\\''")),
        "the file holds the effective text"
    );
    assert_eq!(
        pre[1..],
        [
            format!("pacman-key --recv-keys {FPR} && pacman-key --lsign-key {FPR}"),
            "gpgconf --homedir /etc/pacman.d/gnupg --kill all".to_string(),
        ],
        "one live key import, only for the signed repository, then the live agent stops \
         so no chroot gpg can reach it"
    );
    assert!(
        !pre.iter().any(|c| c.contains("/mnt/etc/pacman.conf")),
        "the target file is not created before pacstrap (that would leave a .pacnew)"
    );

    let plan =
        ai::core::services::system::SystemService::build_pacstrap_plan(&state, &no_storage())
            .commands;
    let refresh = "pacman --config /run/archinstall-rs/pacman.conf -Syy --noconfirm --noprogressbar --color never";
    assert_eq!(plan[0], refresh);
    let pacstrap = plan
        .iter()
        .position(|c| c.contains("pacstrap "))
        .expect("pacstrap step");
    let step = &plan[pacstrap];
    assert_eq!(
        step.matches("pacstrap -C /run/archinstall-rs/pacman.conf -K /mnt ")
            .count(),
        2,
        "{step}"
    );
    assert!(!step.contains("pacstrap -K"), "{step}");
    assert!(
        step.contains(&format!("|| ({refresh} && ")),
        "the retry refreshes with -C too: {step}"
    );
    assert_eq!(
        plan[pacstrap + 1..],
        [
            "install -m 0644 /run/archinstall-rs/pacman.conf /mnt/etc/pacman.conf".to_string(),
            "install -m 0644 /etc/pacman.d/mirrorlist /mnt/etc/pacman.d/mirrorlist".to_string(),
            "rm -f /mnt/etc/pacman.conf.pacnew /mnt/etc/pacman.d/mirrorlist.pacnew".to_string(),
            format!(
                "(umask 077 && pacman-key --export {FPR} > /run/archinstall-rs/key-{FPR}.asc) \
                 && test -s /run/archinstall-rs/key-{FPR}.asc \
                 && pacman-key --gpgdir /mnt/etc/pacman.d/gnupg --add /run/archinstall-rs/key-{FPR}.asc \
                 && pacman-key --gpgdir /mnt/etc/pacman.d/gnupg --lsign-key {FPR}; \
                 rc=$?; rm -f /run/archinstall-rs/key-{FPR}.asc; exit $rc"
            ),
            "gpgconf --homedir /mnt/etc/pacman.d/gnupg --kill all".to_string(),
        ]
    );
    assert!(
        !plan.iter().any(|c| c.contains("arch-chroot")),
        "the target keyring is written from the live side: {plan:#?}"
    );
}

#[test]
fn repository_credentials_never_reach_the_full_step_log() {
    let mut state = state();
    let host = state.pacman_host_override.as_mut().unwrap();
    host.pacman_conf = ARCH_PACMAN_CONF
        .replace(
            "[core]\n",
            "[privaterepo]\nServer = https://alice:livepass@private.example.org/$arch\n\n[core]\n",
        )
        .replace(
            "[extra]\n",
            "[extra]\nServer = https://bob:extrapass@mirror.example.org/$repo/os/$arch\n",
        );
    let mut repo = custom("credrepo", RepoSignature::Never, None);
    repo.url = "https://carol:custompass@repo.example.org/$repo/$arch".into();
    state.custom_repos.push(repo);

    let written = state.effective_pacman_conf().unwrap();
    for (section, secret) in [
        ("#[privaterepo]", "livepass"),
        ("[extra]", "extrapass"),
        ("[credrepo]", "custompass"),
    ] {
        assert!(written.contains(section), "{written}");
        assert!(
            written.contains(secret),
            "the file keeps the credentials: {written}"
        );
    }
    let pre_cmds = ai::core::services::system::SystemService::build_pre_install_plan(&state);
    let log = pre_cmds[0].for_full_log();
    for secret in [
        "alice",
        "livepass",
        "bob",
        "extrapass",
        "carol",
        "custompass",
    ] {
        assert!(!log.contains(secret), "{secret} leaked: {log}");
    }
    for masked in [
        "#Server = https://***@private.example.org/$arch",
        "Server = https://***@mirror.example.org/$repo/os/$arch",
        "Server = https://***@repo.example.org/$repo/$arch",
    ] {
        assert!(log.contains(masked), "{masked}: {log}");
    }
    assert!(log.contains("Include = /etc/pacman.d/mirrorlist"), "{log}");
}

#[test]
fn unsigned_custom_repositories_import_no_keys() {
    let mut state = state();
    state
        .custom_repos
        .push(custom("plainrepo", RepoSignature::Never, None));
    let pre = ai::core::services::system::SystemService::build_pre_install_plan(&state);
    assert_eq!(pre.len(), 1, "{pre:#?}");
    let plan =
        ai::core::services::system::SystemService::build_pacstrap_plan(&state, &no_storage())
            .commands;
    assert!(!plan.iter().any(|c| c.contains("pacman-key")), "{plan:#?}");
    assert!(!plan.iter().any(|c| c.contains("gpgconf")), "{plan:#?}");
}

#[test]
fn lookups_are_exact_and_use_the_effective_configuration() {
    let mut state = state();
    state.optional_repos.clear();
    assert!(matches!(
        state.lookup_package("gtk+3"),
        PackageLookup::Package { ref repo, .. } if repo == "extra"
    ));
    assert_eq!(
        state.lookup_package("xfce4"),
        PackageLookup::Group {
            name: "xfce4".into(),
            members: 3
        }
    );
    assert_eq!(state.lookup_package("gtk"), PackageLookup::NotFound);
    assert_eq!(state.lookup_package("custom-only"), PackageLookup::NotFound);

    // With the custom repository the effective configuration (passed to pacman) has it.
    state
        .custom_repos
        .push(custom("vmhrepo", RepoSignature::Never, None));
    assert!(matches!(
        state.lookup_package("custom-only"),
        PackageLookup::Package { ref repo, .. } if repo == "vmhrepo"
    ));
    // The live system has no database for it, so unknown names are only unverifiable.
    match state.lookup_package("nothing-like-this") {
        PackageLookup::Unverified { note } => assert!(note.contains("vmhrepo"), "{note}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn repositories_without_a_live_database_make_unknown_names_unverifiable() {
    for (repo, synced) in [
        (OptionalRepo::Testing, false),
        (OptionalRepo::Multilib, false),
        (OptionalRepo::Multilib, true),
    ] {
        let mut state = state();
        state.optional_repos = [repo].into();
        if synced {
            let mut host = fake_pacman_host();
            host.synced_dbs.push("multilib".into());
            state.pacman_host_override = Some(host);
        }
        let got = state.lookup_package("nothing-like-this");
        assert_eq!(
            matches!(got, PackageLookup::Unverified { .. }),
            !synced,
            "{repo:?} synced={synced}: {got:?}"
        );
    }
}

#[test]
fn the_dry_run_preview_notes_unverifiable_and_missing_names_separately() {
    let mut state = state();
    state.optional_repos.clear();
    state
        .additional_packages
        .push(ai::core::types::AdditionalPackage {
            name: "nothing-like-this".into(),
            repo: String::new(),
            version: String::new(),
            description: String::new(),
        });
    let plan =
        ai::core::services::system::SystemService::build_pacstrap_plan(&state, &no_storage())
            .commands;
    let notes: Vec<&String> = plan.iter().filter(|c| c.starts_with("echo ")).collect();
    assert_eq!(notes.len(), 1, "{plan:#?}");
    assert!(notes[0].contains("Not found in the repositories of the effective pacman.conf"));
    assert!(notes[0].contains(" nothing-like-this"), "{}", notes[0]);
    assert!(!notes[0].contains(" base "), "base is known: {}", notes[0]);

    state.optional_repos.insert(OptionalRepo::Testing);
    let plan =
        ai::core::services::system::SystemService::build_pacstrap_plan(&state, &no_storage())
            .commands;
    let notes: Vec<&String> = plan.iter().filter(|c| c.starts_with("echo ")).collect();
    assert_eq!(notes.len(), 1, "{plan:#?}");
    assert!(
        notes[0].contains("Not verifiable before the refresh"),
        "{}",
        notes[0]
    );
}

// --- Custom repositories in the TUI ---

fn press(app: &mut ai::app::AppState, code: KeyCode) {
    ai::input::top::handle_event(app, Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

fn type_str(app: &mut ai::app::AppState, text: &str) {
    for c in text.chars() {
        press(app, KeyCode::Char(c));
    }
}

fn on_mirrors_screen() -> ai::app::AppState {
    let mut app = state();
    app.selected_index = app
        .menu_entries
        .iter()
        .position(|e| e.screen == Screen::MirrorsRepos)
        .expect("Mirrors entry");
    app.focus = ai::core::types::Focus::Content;
    app.mirrors_focus_index = 3;
    app
}

fn info_text(app: &ai::app::AppState) -> String {
    assert_eq!(
        app.popup_kind,
        Some(PopupKind::Info),
        "{:?}",
        app.popup_kind
    );
    app.popup_items.join("\n")
}

/// Rendered screen text (for checking that a popup is drawn as a text field).
fn screen(app: &mut ai::app::AppState) -> String {
    use ratatui::{Terminal, backend::TestBackend};
    let (w, h) = (160u16, 48u16);
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| ai::render::draw(f, app)).unwrap();
    let buf = terminal.backend().buffer();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_signed_custom_repository_is_added_through_validated_text_fields() {
    let mut app = on_mirrors_screen();
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.popup_kind, Some(PopupKind::MirrorsCustomRepoName));

    type_str(&mut app, "core");
    assert!(
        screen(&mut app).contains("> core"),
        "the name popup is a text field"
    );
    press(&mut app, KeyCode::Enter);
    assert!(info_text(&app).contains("reserved"), "{}", info_text(&app));
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.popup_kind, Some(PopupKind::MirrorsCustomRepoName));
    assert_eq!(
        app.custom_input_buffer, "core",
        "the rejected text can be corrected"
    );
    for _ in 0..4 {
        press(&mut app, KeyCode::Backspace);
    }
    type_str(&mut app, "my.repo");
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.popup_kind, Some(PopupKind::MirrorsCustomRepoUrl));

    type_str(&mut app, "file:///srv/repo");
    assert!(screen(&mut app).contains("> file:///srv/repo"));
    press(&mut app, KeyCode::Enter);
    assert!(info_text(&app).contains("file://"), "{}", info_text(&app));
    press(&mut app, KeyCode::Enter);
    app.custom_input_buffer.clear();
    type_str(&mut app, "https://repo.example.org/$repo/os/$arch");
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.popup_kind, Some(PopupKind::MirrorsCustomRepoSig));
    press(&mut app, KeyCode::Enter); // Required is preselected
    assert_eq!(app.popup_kind, Some(PopupKind::MirrorsCustomRepoSignOpt));
    assert_eq!(app.popup_items, ["TrustedOnly", "TrustAll"]);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.popup_kind, Some(PopupKind::MirrorsCustomRepoKey));

    type_str(&mut app, "0123 4567");
    assert!(
        screen(&mut app).contains("> 0123 4567"),
        "the key popup is a text field"
    );
    press(&mut app, KeyCode::Enter);
    assert!(
        info_text(&app).contains("40 hexadecimal"),
        "{}",
        info_text(&app)
    );
    press(&mut app, KeyCode::Enter);
    app.custom_input_buffer.clear();
    type_str(
        &mut app,
        "0123 4567 89ab cdef 0123  4567 89AB CDEF 0123 4567",
    );
    press(&mut app, KeyCode::Enter);
    assert!(!app.popup_open);
    assert_eq!(app.custom_repos.len(), 1);
    let repo = &app.custom_repos[0];
    assert_eq!(repo.name, "my.repo");
    assert_eq!(repo.signature, RepoSignature::Required);
    assert_eq!(repo.sign_option, Some(RepoSignOption::TrustAll));
    assert_eq!(repo.key_fingerprint.as_deref(), Some(FPR));
    assert!(
        app.repository_errors().is_empty(),
        "{:?}",
        app.repository_errors()
    );

    // The same name is refused the second time.
    press(&mut app, KeyCode::Enter);
    type_str(&mut app, "my.repo");
    press(&mut app, KeyCode::Enter);
    assert!(
        info_text(&app).contains("more than once"),
        "{}",
        info_text(&app)
    );
}

#[test]
fn an_unsigned_custom_repository_needs_no_fingerprint() {
    let mut app = on_mirrors_screen();
    press(&mut app, KeyCode::Enter);
    type_str(&mut app, "localrepo");
    press(&mut app, KeyCode::Enter);
    type_str(&mut app, "http://127.0.0.1:8080/repo");
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Enter);
    assert!(!app.popup_open, "{:?}", app.popup_kind);
    assert_eq!(app.custom_repos[0].signature, RepoSignature::Never);
    assert_eq!(app.custom_repos[0].key_fingerprint, None);
}

#[test]
fn the_custom_server_popup_is_a_text_field() {
    let mut app = on_mirrors_screen();
    app.mirrors_focus_index = 1;
    // Left over from a list popup: must not be drawn as rows of the text field.
    app.popup_items = vec!["stale-row".into()];
    app.popup_visible_indices = vec![0];
    app.open_mirrors_custom_server_input();
    assert_eq!(app.popup_kind, Some(PopupKind::MirrorsCustomServerInput));
    assert!(app.popup_items.is_empty() && app.popup_visible_indices.is_empty());
    type_str(&mut app, "https://mirror.example/$repo/os/$arch");
    let text = screen(&mut app);
    assert!(
        text.contains("> https://mirror.example/$repo/os/$arch"),
        "the typed URL is visible: {text}"
    );
    assert!(!text.contains("stale-row"), "{text}");
    press(&mut app, KeyCode::Enter);
    assert_eq!(
        app.mirrors_custom_servers,
        ["https://mirror.example/$repo/os/$arch"]
    );
}

#[test]
fn custom_repositories_can_be_removed_in_the_mirrors_screen() {
    let mut app = on_mirrors_screen();
    let mut broken = custom("nokey", RepoSignature::Required, None);
    broken.key_fingerprint = None;
    app.custom_repos
        .push(custom("keep", RepoSignature::Never, None));
    app.custom_repos.push(broken);
    assert_eq!(app.repository_errors().len(), 1);
    press(&mut app, KeyCode::Right);
    assert_eq!(app.mirrors_custom_repo_index, 1);
    assert!(screen(&mut app).contains("> [nokey]"));
    press(&mut app, KeyCode::Delete);
    assert_eq!(app.custom_repos.len(), 1);
    assert_eq!(app.custom_repos[0].name, "keep");
    assert!(app.repository_errors().is_empty());
}

#[test]
fn additional_packages_accept_groups_and_exact_names_only() {
    let mut app = state();
    app.optional_repos.clear();
    app.open_additional_package_input();
    type_str(&mut app, "gtk");
    press(&mut app, KeyCode::Enter);
    assert!(info_text(&app).contains("No package or group named 'gtk'"));
    press(&mut app, KeyCode::Enter);
    type_str(&mut app, "gtk+3");
    press(&mut app, KeyCode::Enter);
    type_str(&mut app, "xfce4");
    press(&mut app, KeyCode::Enter);
    let names: Vec<&str> = app
        .additional_packages
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, ["gtk+3", "xfce4"]);
    assert_eq!(app.additional_packages[1].repo, "group");

    // With testing selected (no live database) an unknown name is added with a note.
    app.optional_repos.insert(OptionalRepo::Testing);
    type_str(&mut app, "only-in-testing");
    press(&mut app, KeyCode::Enter);
    assert!(
        info_text(&app).contains("core-testing"),
        "{}",
        info_text(&app)
    );
    assert_eq!(app.additional_packages.len(), 3);
}
