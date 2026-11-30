#!/usr/bin/env python3
"""Guest-side driver: runs inside the Arch ISO VM and drives the real archinstall-rs TUI.

    drive.py <job.json> <results-dir>

The TUI runs in a tmux session sized 160x48. Every step sends keys with `tmux send-keys` and
then waits until `tmux capture-pane -p` shows the expected text (no blind sleeps). Each step's
screen is saved under <results-dir>/screens/ so a failed run shows where it stopped.

The only change made to the installed system beyond what the installer does is enabling
`serial-getty@ttyS0.service`, so the host's boot phase can log in over the serial console.

Exit status 0 means the installer reported completion and the post-install step succeeded.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

SESSION = "vmh"
WORKDIR = Path("/root/work")
BINARY = "/run/vmh/payload/archinstall-rs"
COLS, ROWS = 160, 48
STEP_TIMEOUT = 30.0
POLL = 0.15
SELECTED = "▶ "  # "▶ ", ratatui highlight symbol used by the menu and list popups
# Characters the TUI's text popups treat as commands (audit item F22): `q` closes the popup,
# `/` starts a search and Space toggles. Typed credentials must avoid them.
TEXT_POPUP_RESERVED = set("q/ ")

# The installer reports every empty or dropped config field as a "missing section" (empty
# lists, the deliberately dropped target disk, passwords). Only these prefixes indicate that
# the scenario config did not apply; a scenario can extend the list via
# install.required_loaded_sections.
REQUIRED_LOADED = (
    "Locales", "Mirrors: regions", "Disks: mode", "Bootloader", "System: hostname",
    "System: timezone", "Experience", "Kernels", "Network", "Swap", "Audio",
)


class DriveError(Exception):
    pass


def log(msg: str) -> None:
    print(f"[guest {time.strftime('%H:%M:%S')}] {msg}", flush=True)


def tmux(*args: str, check: bool = True) -> str:
    p = subprocess.run(["tmux", *args], capture_output=True, text=True)
    if check and p.returncode != 0:
        raise DriveError(f"tmux {' '.join(args)} failed: {p.stderr.strip()}")
    return p.stdout


class Tui:
    def __init__(self, results: Path):
        self.screens = results / "screens"
        self.screens.mkdir(parents=True, exist_ok=True)
        self.n = 0

    def start(self, argv: list[str], env: dict[str, str]) -> None:
        tmux("kill-session", "-t", SESSION, check=False)
        env_args = [f"{k}={v}" for k, v in env.items()]
        tmux(
            "new-session", "-d", "-s", SESSION, "-x", str(COLS), "-y", str(ROWS),
            "-c", str(WORKDIR), "env", *env_args, *argv,
        )
        # Keep the pane after the TUI exits so its last screen can still be captured.
        tmux("set-option", "-t", SESSION, "remain-on-exit", "on")

    def screen(self) -> str:
        return tmux("capture-pane", "-p", "-t", SESSION)

    def alive(self) -> bool:
        out = tmux("display-message", "-p", "-t", SESSION, "#{pane_dead}", check=False)
        return out.strip() == "0"

    def snap(self, label: str) -> str:
        self.n += 1
        text = self.screen()
        safe = re.sub(r"[^A-Za-z0-9_.-]+", "-", label)[:60]
        (self.screens / f"{self.n:03d}-{safe}.txt").write_text(text)
        return text

    def keys(self, *names: str) -> None:
        tmux("send-keys", "-t", SESSION, *names)

    def type_text(self, text: str) -> None:
        tmux("send-keys", "-t", SESSION, "-l", text)

    def wait(self, pred, what: str, timeout: float = STEP_TIMEOUT) -> str:
        """Poll the screen until `pred(screen)` is truthy; fail with a snapshot on timeout."""
        deadline = time.monotonic() + timeout
        while True:
            text = self.screen()
            if pred(text):
                return text
            if not self.alive():
                self.snap(f"tui-exited-{what}")
                raise DriveError(f"TUI exited while waiting for {what}")
            if time.monotonic() > deadline:
                self.snap(f"timeout-{what}")
                raise DriveError(f"timeout ({timeout:.0f}s) waiting for {what}")
            time.sleep(POLL)

    def wait_text(self, needle: str, what: str | None = None, timeout: float = STEP_TIMEOUT) -> str:
        return self.wait(lambda s: needle in s, what or repr(needle), timeout)

    def wait_change(self, before: str, what: str, timeout: float = STEP_TIMEOUT) -> str:
        return self.wait(lambda s: s != before, what, timeout)


# ------------------------------------------------------------------- screen parsing helpers


def menu_selection(screen: str) -> str | None:
    """Label of the highlighted main-menu row (left panel, first 30 columns)."""
    for line in screen.splitlines():
        left = line[:30]
        if SELECTED in left:
            return left.split(SELECTED, 1)[1].strip(" │")
    return None


def panel(screen: str, title: str) -> list[str]:
    """Rows of the bordered panel whose top border contains `title` (column-sliced)."""
    lines = screen.splitlines()
    for i, line in enumerate(lines):
        col = line.find(title)
        if col < 0:
            continue
        left = line.rfind("┌", 0, col)
        right = line.find("┐", col)
        if left < 0 or right < 0:
            continue
        rows = []
        for row in lines[i + 1:]:
            seg = row[left:right + 1]
            if seg.startswith("└"):
                break
            rows.append(seg.strip("│").rstrip())
        return rows
    return []


def decision_rows(screen: str) -> list[str]:
    return panel(screen, "Desicion Menu")


def selected_row(rows: list[str]) -> str | None:
    for r in rows:
        if r.startswith(SELECTED):
            return r[len(SELECTED):].strip()
    return None


# ------------------------------------------------------------------- UI steps


class Driver:
    def __init__(self, job: dict, results: Path):
        self.job = job
        self.results = results
        self.tui = Tui(results)
        self.creds = job["credentials"]
        self.install = job.get("install", {})

    # --- navigation

    def menu_focus(self) -> None:
        """Move focus to the main menu (no popup may be open)."""
        s = self.tui.screen()
        if "Main Menu (focused)" in s:
            return
        self.tui.keys("Escape")
        self.tui.wait_text("Main Menu (focused)", "main menu focus")

    def goto(self, label: str) -> str:
        """Open the main-menu section `label` and return the screen with content focused."""
        self.menu_focus()
        for _ in range(30):
            s = self.tui.screen()
            cur = menu_selection(s)
            if cur == label:
                break
            self.tui.keys("Down")
            self.tui.wait(lambda t, c=cur: menu_selection(t) != c, f"menu move from {cur!r}")
        else:
            raise DriveError(f"menu entry {label!r} not found")
        self.tui.keys("Enter")
        s = self.tui.wait_text("Desicion Menu (focused)", f"{label} content focus")
        self.tui.snap(f"open-{label}")
        return s

    def select_decision(self, prefix: str) -> str:
        """Move the decision-menu highlight to the row starting with `prefix`."""
        for _ in range(30):
            s = self.tui.screen()
            cur = selected_row(decision_rows(s))
            if cur is not None and cur.startswith(prefix):
                return s
            self.tui.keys("Down")
            self.tui.wait_change(s, f"decision move towards {prefix!r}")
        raise DriveError(f"decision row {prefix!r} not found")

    def popup_select(self, needle: str, title: str) -> None:
        """In an open list popup, move to the row containing `needle` and press Enter."""
        for _ in range(60):
            s = self.tui.screen()
            rows = panel(s, title)
            cur = selected_row(rows)
            if cur is not None and needle in cur:
                break
            self.tui.keys("Down")
            self.tui.wait_change(s, f"popup move towards {needle!r}")
        else:
            raise DriveError(f"popup row {needle!r} not found in {title!r}")
        self.tui.snap(f"popup-select-{needle}")
        self.tui.keys("Enter")

    def enter_text(self, value: str, what: str) -> None:
        """Type into an open text-input popup and confirm with Enter."""
        bad = TEXT_POPUP_RESERVED & set(value)
        if bad:
            raise DriveError(f"{what} contains TUI-reserved characters {sorted(bad)} (audit F22)")
        before = self.tui.screen()
        self.tui.type_text(value)
        if value:
            self.tui.wait_change(before, f"typing {what}")
        self.tui.keys("Enter")

    def wait_popup_closed(self, what: str) -> str:
        """Wait until the decision menu is visible and focused again."""
        return self.tui.wait_text("Desicion Menu (focused)", what)

    # --- sections

    def load_config(self) -> None:
        self.goto("Configuration")
        self.select_decision("Load Configuration")
        s = self.tui.screen()
        self.tui.keys("Enter")
        s = self.tui.wait_text("Presets (Enter to load)", "config load popup")
        self.tui.snap("config-load-popup")
        # Row 0 is always ./archinstall-rs.config.toml in the working directory.
        self.tui.keys("Enter")
        s = self.tui.wait(
            lambda t: "Configuration loaded successfully" in t or "Failed to load" in t,
            "config load result",
        )
        self.tui.snap("config-load-result")
        if "Failed to load" in s:
            raise DriveError("installer failed to load the scenario config")
        self.tui.keys("Enter")
        self.wait_popup_closed("config load info closed")
        missing = self.load_missing_sections()
        required = REQUIRED_LOADED + tuple(self.install.get("required_loaded_sections", []))
        unexpected = [m for m in missing if m.startswith(required)]
        log(f"config loaded; missing sections: {missing}")
        if unexpected:
            raise DriveError(f"scenario config did not apply; missing sections: {unexpected}")

    def load_missing_sections(self) -> list[str]:
        text = (WORKDIR / "debug.log").read_text(errors="replace")
        found = re.findall(r"load_config: missing sections -> \[(.*)\]", text)
        if not found:
            return []
        return [p.strip() for p in found[-1].split(",") if p.strip()]

    def select_disk(self) -> None:
        mode = self.install.get("disk_mode", "auto")
        s = self.goto("Disk Partitioning")
        if mode == "auto":
            self.select_decision("Best-effort partition layout")
            self.tui.keys("Enter")
            # The device list popup's rows are "model | path | type | size | ..." tables.
            target = self.install.get("target_disk", "/dev/vda")
            s = self.tui.wait_text(target, "disk device list popup")
            self.tui.snap("disk-list")
            title = self.popup_title_containing(s, target)
            self.popup_select(target, title)
            self.wait_popup_closed("disk selected")
        elif mode == "manual":
            self.select_decision("Manual Partitioning")
            self.tui.keys("Enter")
            target = self.install.get("target_disk", "/dev/vda")
            s = self.tui.wait_text(target, "disk device list popup")
            self.popup_select(target, self.popup_title_containing(s, target))
            for spec in self.install.get("partitions", []):
                self.create_manual_partition(spec)
            self.tui.snap("manual-table-done")
            self.tui.keys("Escape")
            s = self.wait_popup_closed("manual partition table closed")
        elif mode == "premounted":
            self.select_decision("Pre-mounted configuration")
            self.tui.keys("Enter")
            s = self.tui.wait_text("Pre-mounted mode", "pre-mounted probe result")
            self.tui.snap("premounted-probe")
            if "validation failed" in s:
                raise DriveError("pre-mounted validation failed (see screens)")
            self.tui.keys("Enter")
            self.wait_popup_closed("pre-mounted info closed")
        else:
            raise DriveError(f"unsupported install.disk_mode {mode!r}")
        self.tui.snap("disk-done")

    def create_manual_partition(self, spec: dict) -> None:
        """Create one partition in the free space via the Manual Partitioning popups.

        spec: kind (BOOT|SWAP|ROOT|OTHER), fs (e.g. fat32, ext4), mountpoint, and optional
        size_gib (default: the installer's own default, 1 GiB for BOOT, rest of disk for ROOT).
        """
        kind = spec["kind"]
        # These popups draw their list in a box titled "Options" (the window title stays
        # blank), so each step is recognised by its content instead.
        self.wait_partition_table()
        self.popup_select("free", "Options")
        s = self.tui.wait(lambda t: "OTHER" in t and "SWAP" in t, "partition type popup")
        self.popup_select(kind, self.popup_title_containing(s, "OTHER"))
        s = self.tui.wait_text("Units (Enter to select)", "partition size popup")
        self.tui.wait_text("Size (GiB) (focused)", "size field focused")
        if "size_gib" in spec:
            for _ in range(12):
                self.tui.keys("BSpace")
            self.tui.type_text(str(int(spec["size_gib"])))
        self.tui.snap(f"size-{kind}")
        # First Enter moves focus to the units list (GiB preselected), the second confirms.
        self.tui.keys("Enter")
        self.tui.wait(lambda t: "Size (GiB) (focused)" not in t, "units list focused")
        self.tui.keys("Enter")
        if kind == "SWAP":
            self.wait_partition_table(kind)
            return
        fs = spec["fs"]
        s = self.tui.wait(lambda t: "Units (Enter to select)" not in t and f" {fs}" in t, "filesystem popup")
        self.tui.snap(f"fs-{kind}")
        self.popup_select_exact(fs, self.popup_title_containing(s, fs))
        s = self.tui.wait(
            lambda t: "Status   | Path" not in t and f"{SELECTED}{fs}" not in t, "mountpoint popup"
        )
        s = self.tui.snap(f"mountpoint-{kind}")
        mp = spec["mountpoint"]
        if TEXT_POPUP_RESERVED & set(mp):
            # `/` cannot be typed into text popups (audit F22); accept only the installer's
            # prefilled default (/boot for BOOT, / for ROOT, /mnt for OTHER).
            if not re.search(rf">\s*{re.escape(mp)}\s*│", s):
                raise DriveError(
                    f"mountpoint {mp!r} is not the prefilled default and cannot be typed (F22)"
                )
            self.tui.keys("Enter")
        else:
            for _ in range(16):
                self.tui.keys("BSpace")
            self.enter_text(mp, "mountpoint")
        self.wait_partition_table(kind)
        self.tui.snap(f"created-{kind}")

    def wait_partition_table(self, role: str | None = None) -> str:
        """Wait for the partition table; with `role`, until a created row for it is listed."""
        def ready(t: str) -> bool:
            if "Status   | Path" not in t:
                return False
            if role is None:
                return "Free space" in t
            return re.search(rf"created\s+\|[^|]*\|\s*{role}\s", t) is not None
        return self.tui.wait(ready, f"manual partition table{' with ' + role if role else ''}")

    def popup_select_exact(self, value: str, title: str) -> None:
        """Like popup_select, but the highlighted row must equal `value` exactly."""
        for _ in range(30):
            s = self.tui.screen()
            cur = selected_row(panel(s, title))
            if cur == value:
                break
            self.tui.keys("Down")
            self.tui.wait_change(s, f"popup move towards {value!r}")
        else:
            raise DriveError(f"popup row {value!r} not found in {title!r}")
        self.tui.keys("Enter")

    def popup_title_containing(self, screen: str, needle: str) -> str:
        """Find the title text of the bordered box that contains `needle`."""
        lines = screen.splitlines()
        for i, line in enumerate(lines):
            col = line.find(needle)
            if col < 0:
                continue
            for j in range(i - 1, -1, -1):
                left = lines[j].rfind("┌", 0, col)
                if left >= 0:
                    m = re.match(r"┌[─ ]*([^─┐]+?)\s*─", lines[j][left:])
                    if m:
                        return m.group(1).strip()
        raise DriveError(f"no popup box around {needle!r}")

    def set_disk_encryption(self) -> None:
        passphrase = self.creds.get("luks_passphrase")
        if not passphrase:
            return
        self.goto("Disk Encryption")
        self.select_decision("Encryption Type")
        s = self.tui.screen()
        self.tui.keys("Enter")
        s = self.tui.wait_change(s, "encryption type popup")
        title = self.popup_title_containing(s, "LUKS")
        self.popup_select("LUKS", title)
        self.wait_popup_closed("encryption type chosen")
        for prefix, what in (("Password", "LUKS passphrase"), ("Confirm", "LUKS confirm")):
            self.select_decision(prefix)
            s = self.tui.screen()
            self.tui.keys("Enter")
            self.tui.wait_change(s, f"{what} input")
            self.enter_text(passphrase, what)
            s = self.tui.wait(
                lambda t: "Desicion Menu (focused)" in t or "do not match" in t, f"{what} done"
            )
            if "do not match" in s:
                raise DriveError("LUKS passphrases did not match")
        self.tui.snap("diskenc-done")

    def set_root_password(self) -> None:
        pw = self.creds["root_password"]
        self.goto("Root Password")
        self.select_decision("Set password")
        s = self.tui.screen()
        self.tui.keys("Enter")
        self.tui.wait_change(s, "root password input")
        self.enter_text(pw, "root password")
        # Confirmation popup opens right after the first one.
        self.tui.wait(lambda t: "Confirm" in "".join(t.splitlines()[:ROWS]), "confirm input")
        s = self.tui.snap("root-confirm-popup")
        self.enter_text(pw, "root password confirm")
        s = self.tui.wait(
            lambda t: "Desicion Menu (focused)" in t or "do not match" in t, "root password done"
        )
        if "do not match" in s:
            raise DriveError("root passwords did not match")
        self.tui.snap("rootpass-done")

    def add_user(self) -> None:
        user = self.creds["user"]
        pw = self.creds["user_password"]
        sudo = self.creds.get("user_sudo", True)
        self.goto("User Account")
        self.select_decision("Add a user")
        s = self.tui.screen()
        self.tui.keys("Enter")
        self.tui.wait_change(s, "username input")
        self.enter_text(user, "username")
        s = self.tui.wait(
            lambda t: "lowercase ASCII" in t or "assword" in t, "user password input"
        )
        if "lowercase ASCII" in s:
            raise DriveError(f"installer rejected username {user!r}")
        self.tui.snap("user-password-popup")
        self.enter_text(pw, "user password")
        self.tui.wait_change(s, "user password confirm input")
        self.tui.snap("user-confirm-popup")
        s = self.tui.screen()
        self.enter_text(pw, "user password confirm")
        s = self.tui.wait_change(s, "sudo select")
        if "do not match" in s:
            raise DriveError("user passwords did not match")
        s = self.tui.snap("user-sudo-popup")
        title = self.popup_title_containing(s, "Yes") if sudo else None
        if sudo:
            self.popup_select("Yes", title)
        else:
            self.popup_select("No", self.popup_title_containing(s, "No"))
        s = self.wait_popup_closed("user added")
        self.tui.snap("user-done")
        if user not in s:
            log(f"warning: username {user!r} not visible after adding (see screens)")

    def start_install(self) -> None:
        s = self.goto("Install")
        # The [ Install ] button is the last click target; Up from target 0 wraps onto it.
        self.tui.keys("Up")
        time.sleep(0.5)  # focus change has no textual marker; the next wait is text-based
        self.tui.snap("install-button-focused")
        self.tui.keys("Enter")
        s = self.tui.wait(
            lambda t: "Desicion Menu (focused)" not in t or "wipe" in t.lower()
            or "not set" in t or "not selected" in t,
            "install start",
        )
        s = self.tui.snap("install-pressed")
        low = s.lower()
        if "wipe" in low and SELECTED in s and "yes" in low:
            # Destructive confirmation: only ever the scenario's virtual disk.
            title = self.popup_title_containing(s, "Yes")
            self.popup_select("Yes", title)
            s = self.tui.snap("wipe-confirmed")
        if "not set" in s or "not selected" in s or "requires" in s:
            raise DriveError("installer refused to start (requirements popup, see screens)")

    def wait_install_done(self, timeout: float) -> None:
        """Wait for the installer's own completion signal in debug.log (or failure)."""
        debug_log = WORKDIR / "debug.log"
        deadline = time.monotonic() + timeout
        started = False
        last_report = 0.0
        last_screen = 0.0
        while True:
            text = debug_log.read_text(errors="replace") if debug_log.exists() else ""
            if not started and "install_running changed false -> true" in text:
                started = True
                log("installer reports install_running=true")
            if "state: install_completed=true" in text:
                break
            if started and "install_running changed true -> false" in text:
                # Completion is logged in the same loop iteration; give it one more cycle.
                time.sleep(1.0)
                text = debug_log.read_text(errors="replace")
                if "state: install_completed=true" in text:
                    break
                self.tui.snap("install-failed")
                raise DriveError("installer stopped without completing (see run.log/screens)")
            if not self.tui.alive():
                self.tui.snap("tui-exited")
                raise DriveError("TUI exited during install")
            now = time.monotonic()
            if now > deadline:
                self.tui.snap("install-timeout")
                raise DriveError(f"install did not finish within {timeout:.0f}s")
            if now - last_screen > 60:
                last_screen = now
                self.tui.snap("install-progress")
            if now - last_report > 120:
                last_report = now
                runlog = WORKDIR / "run.log"
                tail = runlog.read_text(errors="replace").strip().splitlines()[-1:] \
                    if runlog.exists() else []
                log(f"install running; run.log tail: {tail}")
            time.sleep(2.0)
        s = self.tui.wait_text("Do you want to reboot now?", "reboot prompt", 30)
        self.tui.snap("install-complete")
        self.tui.keys("n")
        self.tui.wait(lambda t: "Do you want to reboot now?" not in t, "reboot prompt closed")
        log("installer reported completion; declined reboot")


# ------------------------------------------------------------------- setup / teardown


def run_shell(script: str, what: str, timeout: float = 600) -> None:
    log(f"running {what}")
    p = subprocess.run(["bash", "-euo", "pipefail", "-c", script], timeout=timeout)
    if p.returncode != 0:
        raise DriveError(f"{what} failed with rc={p.returncode}")


def resolve_regions(config: str) -> str:
    """Replace `@REGION:<Country>@` with the live `reflector --list-countries` row.

    The installer matches regions by the whole row ("Germany   DE   150"), and the mirror
    count changes over time, so configs cannot hard-code it.
    """
    names = re.findall(r"@REGION:([^@]+)@", config)
    if not names:
        return config
    rows: list[str] = []
    # The list comes from archlinux.org, which can fail while the ISO's network is still
    # coming up; retry a bounded number of times.
    for attempt in range(1, 10):
        out = subprocess.run(
            ["reflector", "--list-countries"], capture_output=True, text=True, timeout=60
        )
        rows = [line.strip() for line in out.stdout.splitlines() if line.strip()]
        if out.returncode == 0 and len(rows) > 10:
            break
        log(f"reflector --list-countries attempt {attempt} failed (rc={out.returncode}): "
            f"{out.stderr.strip()[:200]}")
        time.sleep(10)
    for name in names:
        match = [r for r in rows if re.match(rf"{re.escape(name)}\s{{2,}}[A-Z]{{2}}\s", r)]
        if not match:
            raise DriveError(f"region {name!r} not in reflector --list-countries")
        config = config.replace(f"@REGION:{name}@", match[0])
    return config


def post_install(results: Path) -> None:
    """Harness-only change to the target: a serial getty so the boot phase can log in."""
    mounted = subprocess.run(["findmnt", "-n", "/mnt"], capture_output=True, text=True)
    if mounted.returncode != 0:
        raise DriveError("target is not mounted at /mnt after install; cannot enable serial getty")
    run_shell(
        "systemctl --root=/mnt enable serial-getty@ttyS0.service", "enable serial getty", 60
    )
    (results / "target-findmnt.txt").write_text(
        subprocess.run(["findmnt", "-R", "/mnt"], capture_output=True, text=True).stdout
    )


def collect(results: Path, tui: Tui) -> None:
    for name in ("run.log", "debug.log", "archinstall-rs.config.toml", "dry-run.log"):
        src = WORKDIR / name
        if src.exists():
            shutil.copy2(src, results / name)
    try:
        tui.snap("final")
    except DriveError:
        pass


def main() -> int:
    job = json.loads(Path(sys.argv[1]).read_text())
    results = Path(sys.argv[2])
    results.mkdir(parents=True, exist_ok=True)
    install_timeout = float(job["scenario"].get("install_timeout", 3600))
    t0 = time.monotonic()
    drv = Driver(job, results)
    timings: dict[str, float] = {}
    rc = 1
    try:
        shutil.rmtree(WORKDIR, ignore_errors=True)
        WORKDIR.mkdir(parents=True)
        hook = job.get("install", {}).get("pre_install")
        if hook:
            run_shell(hook, "pre-install hook")
        (WORKDIR / "archinstall-rs.config.toml").write_text(resolve_regions(job["config"]))
        timings["prepare_s"] = round(time.monotonic() - t0, 1)

        drv.tui.start(
            [BINARY, "--debug"],
            {"TERM": "xterm-256color", "COLORTERM": "truecolor"},
        )
        drv.tui.wait_text("Main Menu (focused)", "TUI start", 60)
        drv.tui.snap("tui-started")
        t1 = time.monotonic()
        drv.load_config()
        drv.select_disk()
        drv.set_disk_encryption()
        drv.set_root_password()
        drv.add_user()
        drv.start_install()
        timings["configure_s"] = round(time.monotonic() - t1, 1)
        log(f"configuration via TUI done in {timings['configure_s']}s; installing")
        t2 = time.monotonic()
        drv.wait_install_done(install_timeout - (t2 - t0))
        timings["installer_s"] = round(time.monotonic() - t2, 1)
        post_install(results)
        rc = 0
    except (DriveError, subprocess.TimeoutExpired) as e:
        log(f"FAILED: {e}")
    finally:
        collect(results, drv.tui)
        tmux("kill-session", "-t", SESSION, check=False)
        timings["guest_total_s"] = round(time.monotonic() - t0, 1)
        (results / "guest-timings.json").write_text(json.dumps(timings, indent=2) + "\n")
        log(f"timings: {timings}")
    if rc == 0:
        subprocess.run(["umount", "-R", "/mnt"], check=False)
    return rc


if __name__ == "__main__":
    os.environ.setdefault("LANG", "C.UTF-8")
    sys.exit(main())
