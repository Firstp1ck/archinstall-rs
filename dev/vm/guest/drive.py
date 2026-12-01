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
# finalize_manual_partition ignores the typed mountpoint for these kinds; failing early keeps a
# scenario from silently testing a different layout than it names.
FIXED_MOUNTPOINTS = {"BOOT": "/boot", "ROOT": "/"}
# The installer must report install_running=true this soon after Install is pressed;
# otherwise it refused (a popup) and waiting out the install timeout would only hide that.
INSTALL_START_TIMEOUT = 60.0

# The installer reports every empty or dropped config field as a "missing section" (empty
# lists, the deliberately dropped target disk, passwords). Only these prefixes indicate that
# the scenario config did not apply; a scenario can extend the list via
# install.required_loaded_sections. Only labels the loader actually emits are listed
# (src/app/config/io.rs). The check sees empty fields only: the loader maps unknown values
# to defaults silently, so a typo in a scenario value is caught by the boot assertions, if
# at all.
REQUIRED_LOADED = (
    "Locales", "Mirrors: regions", "Disks: mode", "Bootloader", "System: hostname",
    "System: timezone", "Kernels",
)


class DriveError(Exception):
    pass


class RefusedAsExpected(Exception):
    """The installer refused the layout with the scenario's expected message."""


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


# Yes rows of the erase confirmation: before F01 (b7889a4) "Yes — wipe <dev> and continue",
# since then "Yes, erase <dev> and install". Both stay so older binaries (base-commit
# comparison runs) still drive.
WIPE_YES_MARKERS = ("Yes —", "Yes, erase ")


def wipe_yes_marker(screen: str) -> str | None:
    """The Yes-row marker while the installer asks to confirm erasing the disk, else None."""
    if not any(m in screen for m in ("Confirm Disk Wipe", "Erase entire disk?")):
        return None
    return next((m for m in WIPE_YES_MARKERS if m in screen), None)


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
        before = self.tui.screen()
        self.tui.type_text(value)
        if value:
            self.tui.wait_change(before, f"typing {what}")
        self.tui.keys("Enter")

    def wait_popup_closed(self, what: str) -> str:
        """Wait until the decision menu is visible and focused again."""
        # There is no "popup closed" marker. Every popup drawn so far (at 160x48) covers the
        # end of the panel title, turning "Desicion Menu (focused)" into "Desicion Menu (focus",
        # so the full title reappearing means the popup is gone. A narrower popup or another
        # terminal size would break this assumption.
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
        optional = tuple(self.install.get("optional_loaded_sections", []))
        required = tuple(
            r for r in REQUIRED_LOADED + tuple(self.install.get("required_loaded_sections", []))
            if r not in optional
        )
        unexpected = [m for m in missing if m.startswith(required)]
        log(f"config loaded; missing sections: {missing}")
        if unexpected:
            raise DriveError(f"scenario config did not apply; missing sections: {unexpected}")
        expected = self.install.get("expected_load_warnings", [])
        warnings = self.load_warnings()
        if warnings:
            log(f"config load warnings: {warnings}")
        stray = [w for w in warnings if not any(e in w for e in expected)]
        if stray:
            raise DriveError(f"scenario config did not apply; load warnings: {stray}")
        absent = [e for e in expected if not any(e in w for w in warnings)]
        if absent:
            raise DriveError(f"expected load warnings not reported: {absent}")

    def load_warnings(self) -> list[str]:
        """Warnings of the last load (installers since the F25 fix log one per line)."""
        text = (WORKDIR / "debug.log").read_text(errors="replace")
        starts = [m.end() for m in re.finditer(r"load_config: path=", text)]
        last = text[starts[-1]:] if starts else text
        return re.findall(r"load_config: warning -> (.*)", last)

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
                expect_refusal = self.install.get("expect_refusal")
                flat = " ".join(re.sub(r"[│─┌┐└┘]", " ", s).split())
                if expect_refusal and expect_refusal in flat:
                    raise RefusedAsExpected(expect_refusal)
                raise DriveError("pre-mounted validation failed (see screens)")
            self.tui.keys("Enter")
            self.wait_popup_closed("pre-mounted info closed")
        else:
            raise DriveError(f"unsupported install.disk_mode {mode!r}")
        self.tui.snap("disk-done")

    def create_manual_partition(self, spec: dict) -> None:
        """Create one partition in the free space via the Manual Partitioning popups.

        spec: kind (BOOT|SWAP|ROOT|OTHER|BIOS_BOOT), fs (e.g. fat32, ext4), mountpoint, and
        optional size_gib (default: the installer's own default, 1 GiB for BOOT, 1 MiB for
        BIOS_BOOT, rest of disk for ROOT). SWAP and BIOS_BOOT take no fs or mountpoint.
        ROOT and OTHER take an optional encrypt (default false), the answer to the editor's
        "Encrypt with LUKS2?" step; credentials.luks_passphrase is then the one passphrase.
        """
        kind = spec["kind"]
        # These popups draw their list in a box titled "Options" (the window title stays
        # blank), so each step is recognised by its content instead.
        self.wait_partition_table()
        self.popup_select("free", "Options")
        s = self.tui.wait(lambda t: "OTHER" in t and "SWAP" in t, "partition type popup")
        self.popup_select(kind, self.popup_title_containing(s, "OTHER"))
        s = self.tui.wait_text("Units (Enter to select)", "partition size popup")
        self.tui.wait(lambda t: re.search(r"Size \(\w+\) \(focused\)", t) is not None,
                      "size field focused")
        if "size_gib" in spec:
            for _ in range(12):
                self.tui.keys("BSpace")
            self.tui.type_text(str(int(spec["size_gib"])))
        self.tui.snap(f"size-{kind}")
        # First Enter moves focus to the units list (GiB preselected), the second confirms.
        self.tui.keys("Enter")
        self.tui.wait(lambda t: re.search(r"Size \(\w+\) \(focused\)", t) is None,
                      "units list focused")
        self.tui.keys("Enter")
        if kind in ("SWAP", "BIOS_BOOT"):
            self.wait_partition_table(kind)
            return
        fs = spec["fs"]
        s = self.tui.wait(lambda t: "Units (Enter to select)" not in t and f" {fs}" in t, "filesystem popup")
        self.tui.snap(f"fs-{kind}")
        self.popup_select_exact(fs, self.popup_title_containing(s, fs))
        if kind in ("ROOT", "OTHER"):
            s = self.tui.wait(lambda t: "Yes (one passphrase" in t, "encrypt popup")
            self.tui.snap(f"encrypt-{kind}")
            answer = "Yes (one passphrase" if spec.get("encrypt") else "No"
            self.popup_select(answer, self.popup_title_containing(s, "Yes (one passphrase"))
            self.tui.wait(lambda t: "Yes (one passphrase" not in t, "encrypt popup closed")
        s = self.tui.wait(
            lambda t: "Status   | Path" not in t and f"{SELECTED}{fs}" not in t, "mountpoint popup"
        )
        s = self.tui.snap(f"mountpoint-{kind}")
        mp = spec["mountpoint"]
        fixed = FIXED_MOUNTPOINTS.get(kind)
        if fixed and mp != fixed:
            raise DriveError(
                f"{kind} mountpoint {mp!r}: the installer always uses {fixed!r} for {kind} "
                "(src/input/popup/enter.rs, finalize_manual_partition); use a pre-mounted layout"
            )
        if re.search(rf">\s*{re.escape(mp)}\s*│", s):
            # Already the installer's prefilled default (/boot for BOOT, / for ROOT).
            self.tui.keys("Enter")
        else:
            for _ in range(32):
                self.tui.keys("BSpace")
            self.tui.wait(lambda t: re.search(r">\s*│", t) is not None, "mountpoint cleared")
            self.tui.type_text(mp)
            self.tui.wait(lambda t: re.search(rf">\s*{re.escape(mp)}\s*│", t) is not None,
                          f"typed mountpoint {mp}")
            self.tui.snap(f"mountpoint-typed-{kind}")
            self.tui.keys("Enter")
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
        mode = self.install.get("disk_mode", "auto")
        # Pre-mounted volumes are opened by pre_install; the passphrase is only typed at boot.
        if not passphrase or mode == "premounted":
            return
        self.goto("Disk Encryption")
        if mode == "auto":
            self.select_decision("Encryption Type")
            s = self.tui.screen()
            self.tui.keys("Enter")
            s = self.tui.wait_change(s, "encryption type popup")
            title = self.popup_title_containing(s, "LUKS")
            self.popup_select("LUKS", title)
            self.wait_popup_closed("encryption type chosen")
        # Manual mode has no type row: the partitions are marked in the editor.
        self.select_decision("Password")
        s = self.tui.screen()
        self.tui.keys("Enter")
        self.tui.wait_text("Enter encryption password", "LUKS passphrase input")
        self.enter_text(passphrase, "LUKS passphrase")
        # Like the root password, the installer opens the confirmation popup by itself.
        self.tui.wait_text("Confirm encryption password", "LUKS confirm input")
        self.tui.snap("luks-confirm-popup")
        self.enter_text(passphrase, "LUKS confirm")
        s = self.tui.wait(
            lambda t: "Desicion Menu (focused)" in t or "do not match" in t
            or "cannot be empty" in t,
            "LUKS passphrase done",
        )
        if "do not match" in s or "cannot be empty" in s:
            self.tui.snap("luks-rejected")
            raise DriveError("installer rejected the LUKS passphrase (see screens)")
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
        if self.creds.get("edit_loaded_user"):
            # The scenario config lists the user; saved configurations keep no passwords, so
            # Edit user keeps the name and sets the password and sudo choice.
            self.select_decision("Edit user")
            s = self.tui.screen()
            self.tui.keys("Enter")
            # The user list renders as a search box plus an "Options" list.
            self.tui.wait(lambda t: "┌ Options" in t, "edit user list")
            self.popup_select(user, "Options")
            self.tui.wait(lambda t: "Edit username" in t, "edit username input")
            self.enter_text("", "username (kept)")
        else:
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
        # Wait for the named popup, not any change: long passwords redraw the masked field
        # while they are typed, and a bare wait_change can return mid-typing.
        self.tui.wait(lambda t: "Confirm User Password" in t, "user password confirm input")
        self.tui.snap("user-confirm-popup")
        self.enter_text(pw, "user password confirm")
        s = self.tui.wait(
            lambda t: "Superuser (sudo)?" in t or "do not match" in t, "sudo select"
        )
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

    def start_install(self) -> bool:
        """Press [ Install ]; True once the installer reports install_running=true.

        Confirms a disk-wipe popup if one opens (only ever the scenario's virtual disk) and
        fails fast, with the installer's message, when it refuses to start. With
        `install.expect_refusal`, returns False when the screen shows that text, and fails
        without confirming anything if the installer asks to erase or starts instead.
        """
        expect_refusal = self.install.get("expect_refusal")
        debug_log = WORKDIR / "debug.log"
        offset = len(debug_log.read_bytes()) if debug_log.exists() else 0
        self.goto("Install")
        # The [ Install ] button is the last click target; Up from target 0 wraps onto it.
        self.tui.keys("Up")
        time.sleep(0.5)  # focus change has no textual marker; the next wait is text-based
        self.tui.snap("install-button-focused")
        self.tui.keys("Enter")
        deadline = time.monotonic() + INSTALL_START_TIMEOUT
        wipe_confirmed = False
        while True:
            raw = debug_log.read_bytes()[offset:] if debug_log.exists() else b""
            new = raw.decode(errors="replace")
            if "install_running changed false -> true" in new:
                self.tui.snap("install-started")
                if expect_refusal:
                    raise DriveError(
                        f"installer started although a refusal ({expect_refusal!r}) was expected"
                    )
                return True
            s = self.tui.screen()
            # Popup text wraps between box borders; compare it as one line.
            flat = " ".join(re.sub(r"[│─┌┐└┘]", " ", s).split())
            if expect_refusal and expect_refusal in flat:
                self.tui.snap("install-refused-as-expected")
                return False
            if "start_install: rejected" in new or "Please complete the following" in s:
                self.tui.snap("install-refused")
                issues = [m.group(1).strip() for m in re.finditer(r"│\s*(- [^│]+)", s)]
                raise DriveError(f"installer refused to start: {issues or 'see screens'}")
            yes = None if wipe_confirmed else wipe_yes_marker(s)
            if yes and expect_refusal:
                self.tui.snap("wipe-confirm-unexpected")
                raise DriveError(
                    f"installer asked to erase the disk although a refusal ({expect_refusal!r}) "
                    "was expected"
                )
            if yes:
                self.tui.snap("wipe-confirm")
                # No is preselected; move to the Yes row explicitly.
                self.popup_select(yes, self.popup_title_containing(s, yes))
                wipe_confirmed = True
                self.tui.snap("wipe-confirmed")
            if not self.tui.alive():
                self.tui.snap("tui-exited")
                raise DriveError("TUI exited after pressing Install")
            if time.monotonic() > deadline:
                self.tui.snap("install-not-started")
                raise DriveError(
                    f"installer did not start within {INSTALL_START_TIMEOUT:.0f}s of pressing "
                    "Install (popup on the last screen?)"
                )
            time.sleep(POLL)

    def stop_install(self, seen: str) -> None:
        """Ctrl+C during the install, then choose "Stop the installation" in the confirmation."""
        log(f"run.log shows {seen!r}; pressing Ctrl+C")
        self.tui.keys("C-c")
        self.tui.wait_text("Stop the installation?", "stop confirmation")
        self.tui.snap("stop-confirm")
        # "Keep installing" is preselected; the stop is the first option.
        self.tui.keys("Up")
        self.tui.keys("Enter")
        log("chose Stop the installation")

    def wait_install_done(self, timeout: float) -> None:
        """Wait for the installer's own completion signal in debug.log (or failure)."""
        debug_log = WORKDIR / "debug.log"
        deadline = time.monotonic() + timeout
        started = False
        stop_on = self.install.get("stop_on")
        last_report = 0.0
        last_screen = 0.0
        while True:
            if stop_on:
                runlog = WORKDIR / "run.log"
                if runlog.exists() and stop_on in runlog.read_text(errors="replace"):
                    self.stop_install(stop_on)
                    stop_on = None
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
                expected = self.install.get("expect_install_failure")
                if expected:
                    runlog = WORKDIR / "run.log"
                    log_text = runlog.read_text(errors="replace") if runlog.exists() else ""
                    if expected not in log_text:
                        raise DriveError(
                            f"installer failed, but run.log lacks the expected {expected!r}"
                        )
                    log(f"installer failed as expected ({expected!r} in run.log)")
                    return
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
        if self.install.get("expect_install_failure"):
            self.tui.snap("install-completed-unexpectedly")
            raise DriveError("installer completed, but the scenario expects the install to fail")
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

    Installers before the F25 fix matched regions by the whole row ("Germany   DE   150"),
    whose mirror count changes over time; current ones also accept the bare country name.
    Scenarios keep the placeholder so they still run against older control binaries.
    """
    names = re.findall(r"@REGION:([^@]+)@", config)
    if not names:
        return config
    rows: list[str] = []
    # The list comes from archlinux.org, which can fail while the ISO's network is still
    # coming up; retry a bounded number of times.
    for attempt in range(1, 10):
        try:
            out = subprocess.run(
                ["reflector", "--list-countries"], capture_output=True, text=True, timeout=60
            )
        except subprocess.TimeoutExpired:
            log(f"reflector --list-countries attempt {attempt} timed out after 60s")
            time.sleep(10)
            continue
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


def check_canary(prefix: str) -> None:
    """Fail if a file named `<prefix>*` exists on the live ISO or the target (install.canary).

    Scenarios put `$(touch${IFS}<prefix>-x)` into passwords; such a file means some shell
    executed a password instead of passing it through.
    """
    p = subprocess.run(
        ["find", "/", "/mnt", "-xdev", "-name", f"{prefix}*", "-print"],
        capture_output=True, text=True, timeout=120,
    )
    # /mnt's own submounts (ESP, /home) are separate file systems; search them explicitly.
    subs = subprocess.run(["findmnt", "-Rnlo", "TARGET", "/mnt"], capture_output=True, text=True)
    hits = p.stdout.split()
    for target in subs.stdout.split():
        q = subprocess.run(["find", target, "-xdev", "-name", f"{prefix}*", "-print"],
                           capture_output=True, text=True, timeout=120)
        hits += q.stdout.split()
    hits = sorted(set(hits))
    if hits:
        raise DriveError(f"canary files found, a password was executed by a shell: {hits}")
    log(f"canary {prefix!r}: no files found")


def post_install(results: Path, install: dict) -> None:
    """Harness-only change to the target: a serial getty so the boot phase can log in."""
    mounted = subprocess.run(["findmnt", "-n", "/mnt"], capture_output=True, text=True)
    if mounted.returncode != 0:
        raise DriveError("target is not mounted at /mnt after install; cannot enable serial getty")
    if install.get("canary"):
        check_canary(install["canary"])
    check = install.get("post_install_check")
    if check:
        # Runs on the live ISO after the installer finished; a non-zero exit fails the run.
        run_shell(check, "post-install check")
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
        try:
            drv.select_disk()
        except RefusedAsExpected:
            started = False
        else:
            drv.set_disk_encryption()
            drv.set_root_password()
            drv.add_user()
            started = drv.start_install()
        timings["configure_s"] = round(time.monotonic() - t1, 1)
        if started:
            log(f"configuration via TUI done in {timings['configure_s']}s; installing")
            t2 = time.monotonic()
            drv.wait_install_done(install_timeout - (t2 - t0))
            timings["installer_s"] = round(time.monotonic() - t2, 1)
            if drv.install.get("expect_install_failure"):
                check = drv.install.get("failure_check")
                if check:
                    # Runs on the live ISO with the failed target still mounted at /mnt.
                    run_shell(check, "failure check")
            else:
                post_install(results, drv.install)
        else:
            log(f"installer refused as expected: {drv.install['expect_refusal']!r}")
        rc = 0
    except (DriveError, subprocess.TimeoutExpired) as e:
        log(f"FAILED: {e}")
    finally:
        collect(results, drv.tui)
        tmux("kill-session", "-t", SESSION, check=False)
        timings["guest_total_s"] = round(time.monotonic() - t0, 1)
        (results / "guest-timings.json").write_text(json.dumps(timings, indent=2) + "\n")
        log(f"timings: {timings}")
    if rc == 0 and "expect_refusal" not in drv.install \
            and "expect_install_failure" not in drv.install:
        # The host syncs and force-powers off afterwards, which also unmounts; a failure here
        # is logged for diagnosis rather than failing an otherwise complete install.
        um = subprocess.run(["umount", "-R", "/mnt"], capture_output=True, text=True)
        log(f"umount -R /mnt rc={um.returncode} {um.stderr.strip()[:200]}")
    return rc


if __name__ == "__main__":
    os.environ.setdefault("LANG", "C.UTF-8")
    sys.exit(main())
