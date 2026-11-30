#!/usr/bin/env python3
"""Headless QEMU harness: install archinstall-rs in an Arch ISO guest, then boot the result.

Usage (normally through the ``dev/vm/run-scenario`` wrapper, which adds the VM lock and an
outer timeout):

    run_scenario.py <scenario> --binary <path> [--boot-only <run-dir>] [--wrong-password]

Phases:
  install  Boot the Arch ISO by direct kernel boot, share the binary and a guest driver over
           9p, run the real TUI in tmux inside the guest (``guest/drive.py``), power off.
  boot     Boot the installed disk alone (same OVMF VARS copy), log in on the serial console
           with the scenario's credentials, run the scenario's assertions, power off.

Exit status: 0 only when every requested phase passed. A machine-readable summary is written
to ``<run-dir>/result.json`` and printed as the last stdout line prefixed with ``VMH_RESULT``.
"""

from __future__ import annotations

import argparse
import datetime as _dt
import hashlib
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import tomllib
import traceback
from pathlib import Path

import pexpect

HERE = Path(__file__).resolve().parent
SCENARIO_DIR = HERE / "scenarios"
GUEST_DIR = HERE / "guest"

# All writes stay below these two directories (host policy: never the repo, never RAM /tmp).
SCRATCH_ROOT = Path("/mnt/SSD_NVME_4TB/Development/Scratch/archinstall-rs-vm")
CACHE_ROOT = Path("/mnt/SSD_NVME_4TB/Development/Caches/archinstall-rs-vm")

DEFAULT_ISO = Path("/mnt/SSD_NVME_4TB/ISO/archlinux-x86_64.iso")
OVMF_CODE = Path("/usr/share/edk2/x64/OVMF_CODE.4m.fd")
OVMF_VARS = Path("/usr/share/edk2/x64/OVMF_VARS.4m.fd")

ISO_SHELL_TIMEOUT = 240
POWEROFF_TIMEOUT = 120
SHELL_PROMPT = "VMH-PS1# "
# The prompt is printed via an escape so the echoed `export PS1=...` line never matches it.
SHELL_PROMPT_SET = r"export PS1='VMH-PS1\043 '"


# Serial output that means the boot phase can no longer reach a login prompt; failing on it
# avoids waiting out the whole boot timeout (OVMF falls through to PXE/HTTP boot otherwise).
BOOT_FAILURE_PATTERNS = [
    (r"BdsDxe: failed to start Boot", "firmware could not start the boot entry"),
    (r"Error preparing initrd", "boot loader could not load the initrd"),
    (r"Kernel panic", "kernel panic"),
    (r"You are in emergency mode", "systemd emergency mode"),
    (r"grub rescue>", "GRUB rescue shell"),
]


class HarnessError(Exception):
    """A phase failed; the message is shown to the user and stored in result.json."""


class Terminated(Exception):
    """SIGTERM/SIGINT from the outer `timeout` or the user; triggers QEMU cleanup."""


def _on_signal(signum, _frame):
    raise Terminated(f"received signal {signum}")


def log(msg: str) -> None:
    ts = _dt.datetime.now().strftime("%H:%M:%S")
    print(f"[vmh {ts}] {msg}", flush=True)


# --------------------------------------------------------------------------- scenarios


def load_scenario(name: str) -> dict:
    """Load a scenario TOML, resolving `base = "<other>"` inheritance (shallow per table)."""
    path = Path(name)
    if not path.suffix:
        path = SCENARIO_DIR / f"{name}.toml"
    if not path.is_file():
        raise HarnessError(f"scenario not found: {path}")
    with path.open("rb") as f:
        data = tomllib.load(f)
    base = data.get("scenario", {}).get("base")
    if base:
        parent = load_scenario(base)
        merged = dict(parent)
        for key, value in data.items():
            if isinstance(value, dict) and isinstance(parent.get(key), dict):
                merged[key] = {**parent[key], **value}
            else:
                merged[key] = value
        merged["scenario"] = {**parent.get("scenario", {}), **data["scenario"]}
        data = merged
    data.setdefault("scenario", {})["file"] = str(path)
    sc = data["scenario"]
    sc["name"] = path.stem  # not inherited from a base scenario
    sc.setdefault("firmware", "uefi")
    sc.setdefault("disk_size", "20G")
    sc.setdefault("install_timeout", 3600)
    sc.setdefault("boot_timeout", 300)
    if sc["firmware"] not in ("uefi", "bios"):
        raise HarnessError(f"scenario firmware must be uefi or bios, got {sc['firmware']!r}")
    creds = data.get("credentials", {})
    for key in ("root_password", "user", "user_password"):
        if not creds.get(key):
            raise HarnessError(f"scenario {sc['name']}: credentials.{key} is required")
    if "config" not in data or not isinstance(data["config"], str):
        raise HarnessError(f"scenario {sc['name']}: top-level `config` string is required")
    return data


# --------------------------------------------------------------------------- ISO cache


def iso_boot_files(iso: Path) -> dict:
    """Extract kernel/initramfs/options from the ISO into a cache keyed by its SHA-256."""
    stat = iso.stat()
    CACHE_ROOT.mkdir(parents=True, exist_ok=True)
    # Hashing 1.5 GB on every run costs seconds; key the hash itself by size+mtime.
    stamp = CACHE_ROOT / f"iso-sha256-{iso.name}-{stat.st_size}-{int(stat.st_mtime)}"
    if stamp.is_file():
        digest = stamp.read_text().strip()
    else:
        h = hashlib.sha256()
        with iso.open("rb") as f:
            for chunk in iter(lambda: f.read(8 << 20), b""):
                h.update(chunk)
        digest = h.hexdigest()
        stamp.write_text(digest + "\n")
    out = CACHE_ROOT / f"iso-{digest[:16]}"
    meta_path = out / "boot.json"
    if meta_path.is_file():
        return json.loads(meta_path.read_text())

    tmp = out.with_name(out.name + ".partial")
    shutil.rmtree(tmp, ignore_errors=True)
    tmp.mkdir(parents=True)
    entry = subprocess.run(
        ["bsdtar", "-xOf", str(iso), "loader/entries/01-archiso-linux.conf"],
        check=True, capture_output=True, text=True,
    ).stdout
    fields = {}
    for line in entry.splitlines():
        parts = line.strip().split(None, 1)
        if len(parts) == 2:
            fields[parts[0]] = parts[1]
    for key in ("linux", "initrd", "options"):
        if key not in fields:
            raise HarnessError(f"ISO loader entry lacks `{key}`: {entry!r}")
    for key, dest in (("linux", "vmlinuz"), ("initrd", "initramfs.img")):
        member = fields[key].lstrip("/")
        with (tmp / dest).open("wb") as f:
            subprocess.run(["bsdtar", "-xOf", str(iso), member], check=True, stdout=f)
    meta = {
        "sha256": digest,
        "kernel": str(out / "vmlinuz"),
        "initrd": str(out / "initramfs.img"),
        "options": fields["options"],
    }
    (tmp / "boot.json").write_text(json.dumps(meta, indent=2) + "\n")
    shutil.rmtree(out, ignore_errors=True)
    tmp.rename(out)
    return meta


# --------------------------------------------------------------------------- QEMU


class Vm:
    """One QEMU process with the serial console on a pexpect pty and HMP on a unix socket."""

    def __init__(self, run_dir: Path, tag: str, args: list[str]):
        self.run_dir = run_dir
        self.tag = tag
        # Unix socket paths are limited to 108 bytes, too short for the run directory; this
        # tiny runtime socket is the only thing the harness puts on /tmp.
        self.sock_dir = Path(tempfile.mkdtemp(prefix="vmh-", dir="/tmp"))
        self.monitor_path = self.sock_dir / "monitor.sock"
        self.serial_log_path = run_dir / f"serial-{tag}.log"
        cmd = [
            "qemu-system-x86_64",
            "-name", f"archinstall-rs-vmh-{tag}",
            "-enable-kvm", "-machine", "q35", "-cpu", "host",
            "-smp", "4", "-m", "4096",
            "-display", "none", "-vga", "std",
            "-serial", "stdio",
            "-monitor", f"unix:{self.monitor_path},server=on,wait=off",
            "-no-reboot",
            "-device", "virtio-rng-pci",
            "-netdev", "user,id=n0",
            "-device", "virtio-net-pci,netdev=n0",
            *args,
        ]
        (run_dir / f"qemu-{tag}.cmd").write_text(" ".join(cmd) + "\n")
        self.serial_log = self.serial_log_path.open("wb")
        self.child = pexpect.spawn(
            cmd[0], cmd[1:], timeout=30, logfile=self.serial_log,
            dimensions=(48, 200), maxread=65536,
        )

    def expect(self, patterns, timeout: float, what: str) -> int:
        """Wait for one of `patterns`; on timeout/EOF raise HarnessError naming `what`."""
        pats = list(patterns) if isinstance(patterns, list) else [patterns]
        idx = self.child.expect(pats + [pexpect.TIMEOUT, pexpect.EOF], timeout=timeout)
        if idx == len(pats):
            raise HarnessError(f"timeout after {timeout:.0f}s waiting for {what}")
        if idx == len(pats) + 1:
            raise HarnessError(f"QEMU exited while waiting for {what}")
        return idx

    def monitor(self, command: str, timeout: float = 5.0) -> str:
        """Send one HMP command and return its raw output."""
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
            s.settimeout(timeout)
            s.connect(str(self.monitor_path))
            s.sendall(command.encode() + b"\n")
            buf = b""
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                try:
                    chunk = s.recv(4096)
                except TimeoutError:
                    break
                if not chunk:
                    break
                buf += chunk
                # The second prompt follows the command's output.
                if buf.count(b"(qemu)") >= 2:
                    break
            return buf.decode(errors="replace")

    def sendkeys_text(self, text: str) -> None:
        """Type `text` + Enter on the guest keyboard (VGA console), for LUKS prompts."""
        keymap = {c: c for c in "abcdefghijklmnopqrstuvwxyz0123456789"}
        for ch in text:
            if ch not in keymap:
                raise HarnessError("LUKS passphrases typed via sendkey must be [a-z0-9]")
            self.monitor(f"sendkey {keymap[ch]}")
        self.monitor("sendkey ret")

    def wait_exit(self, timeout: float) -> bool:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if not self.child.isalive():
                return True
            try:
                self.child.expect([pexpect.EOF, pexpect.TIMEOUT], timeout=1)
            except pexpect.ExceptionPexpect:
                pass
        return not self.child.isalive()

    def kill(self) -> None:
        """Stop QEMU no matter what state it is in. Safe to call repeatedly."""
        if self.child.isalive():
            try:
                self.monitor("quit", timeout=2)
            except OSError:
                pass
            if not self.wait_exit(5):
                self.child.terminate(force=True)
        try:
            self.child.close(force=True)
        except pexpect.ExceptionPexpect:
            pass
        self.serial_log.close()
        shutil.rmtree(self.sock_dir, ignore_errors=True)

    def screendump(self, name: str) -> None:
        """Save the VGA screen (PPM) for post-mortem; best effort."""
        if self.child.isalive():
            try:
                self.monitor(f"screendump {self.run_dir / name}")
            except OSError:
                pass


def firmware_args(sc: dict, run_dir: Path) -> list[str]:
    if sc["firmware"] == "bios":
        return []
    vars_path = run_dir / "OVMF_VARS.4m.fd"
    if not vars_path.exists():
        shutil.copyfile(OVMF_VARS, vars_path)
    return [
        "-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={OVMF_CODE}",
        "-drive", f"if=pflash,format=raw,unit=1,file={vars_path}",
    ]


class Shell:
    """Root shell on a serial console with a unique prompt and marker-delimited commands."""

    def __init__(self, vm: Vm):
        self.vm = vm
        self.seq = 0

    def init_prompt(self, timeout: float = 30) -> None:
        self.vm.child.sendline(SHELL_PROMPT_SET)
        self.vm.expect(SHELL_PROMPT, timeout, "shell prompt after setting PS1")
        # Wide terminal and no echo keep command output parseable.
        self.run("stty cols 400 rows 48 -echo; bind 'set enable-bracketed-paste off'; "
                 "dmesg -n 1 2>/dev/null; true", timeout)

    def run(self, cmd: str, timeout: float, check: bool = False) -> tuple[int, str]:
        """Run `cmd`, return (rc, output). Output is everything between start/end markers."""
        self.seq += 1
        n = self.seq
        # Markers are assembled by printf so the command echo cannot match them.
        wrapped = (
            f"printf 'VMH_%s_{n}\\n' BEGIN; {{ {cmd} ; }} 2>&1; "
            f"printf 'VMH_%s_{n} rc=%d\\n' END $?"
        )
        self.vm.child.sendline(wrapped)
        self.vm.expect(f"VMH_BEGIN_{n}\r*\n", timeout, f"start of command {cmd!r}")
        # Anchored at the line end: pexpect matches as bytes arrive, so an unanchored
        # pattern could take "rc=1" from a partially received "rc=127".
        self.vm.expect(rf"VMH_END_{n} rc=(\d+)\r*\n", timeout, f"command {cmd!r}")
        out = self.vm.child.before.decode(errors="replace").replace("\r", "")
        rc = int(self.vm.child.match.group(1))
        self.vm.expect(SHELL_PROMPT, 15, "prompt after command")
        if check and rc != 0:
            raise HarnessError(f"guest command failed (rc={rc}): {cmd}\n{out.strip()}")
        return rc, out


# --------------------------------------------------------------------------- phases


def prepare_payload(run_dir: Path, scenario: dict, binary: Path) -> Path:
    payload = run_dir / "payload"
    shutil.rmtree(payload, ignore_errors=True)
    (payload / "guest").mkdir(parents=True)
    shutil.copy2(binary, payload / "archinstall-rs")
    (payload / "archinstall-rs").chmod(0o755)
    for f in GUEST_DIR.iterdir():
        if f.is_file():
            shutil.copy2(f, payload / "guest" / f.name)
    job = {
        "scenario": scenario["scenario"],
        "credentials": scenario["credentials"],
        "install": scenario.get("install", {}),
        "config": scenario["config"],
    }
    (payload / "job.json").write_text(json.dumps(job, indent=2) + "\n")
    return payload


def phase_install(
    run_dir: Path, scenario: dict, binary: Path, iso: Path, timings: dict
) -> None:
    sc = scenario["scenario"]
    boot = iso_boot_files(iso)
    payload = prepare_payload(run_dir, scenario, binary)
    results = run_dir / "results"
    results.mkdir(exist_ok=True)
    disk = run_dir / "disk.qcow2"
    subprocess.run(
        ["qemu-img", "create", "-q", "-f", "qcow2", str(disk), sc["disk_size"]], check=True
    )
    append = f"{boot['options']} console=ttyS0,115200"
    args = firmware_args(sc, run_dir) + [
        "-kernel", boot["kernel"], "-initrd", boot["initrd"], "-append", append,
        "-drive", f"file={iso},media=cdrom,readonly=on",
        "-drive", f"file={disk},if=virtio,format=qcow2,discard=unmap",
        "-virtfs", f"local,path={payload},mount_tag=vmhpayload,security_model=none,readonly=on",
        "-virtfs", f"local,path={results},mount_tag=vmhresults,security_model=none",
    ]
    t0 = time.monotonic()
    log(f"install: booting ISO ({sc['firmware']}) -> {run_dir}")
    vm = Vm(run_dir, "install", args)
    try:
        vm.expect(r"archiso login: ", ISO_SHELL_TIMEOUT, "ISO login prompt on ttyS0")
        vm.child.sendline("root")
        # The ISO's zsh prompt is colourised (escape codes between user and host).
        vm.expect(r"archiso.{0,40}# ", 60, "ISO root shell after login")
        # A plain bash keeps prompts and markers predictable.
        vm.child.sendline("exec bash --noprofile --norc")
        shell = Shell(vm)
        shell.init_prompt()
        timings["iso_boot_s"] = round(time.monotonic() - t0, 1)
        log(f"install: ISO shell ready after {timings['iso_boot_s']}s")
        shell.run(
            "mkdir -p /run/vmh/payload /run/vmh/results && "
            "mount -t 9p -o trans=virtio,version=9p2000.L,ro vmhpayload /run/vmh/payload && "
            "mount -t 9p -o trans=virtio,version=9p2000.L vmhresults /run/vmh/results",
            30, check=True,
        )
        t1 = time.monotonic()
        budget = float(sc["install_timeout"])
        # The guest driver enforces its own per-step timeouts; this outer bound only
        # catches a wedged guest.
        rc, out = shell.run(
            "python3 /run/vmh/payload/guest/drive.py /run/vmh/payload/job.json "
            "/run/vmh/results",
            budget + 120,
        )
        timings["install_s"] = round(time.monotonic() - t1, 1)
        (run_dir / "guest-driver.log").write_text(out)
        guest_timings = results / "guest-timings.json"
        if guest_timings.is_file():
            timings["guest"] = json.loads(guest_timings.read_text())
        tail = "\n".join(out.strip().splitlines()[-15:])
        if rc != 0:
            raise HarnessError(f"guest driver failed (rc={rc}); last lines:\n{tail}")
        log(f"install: guest driver passed after {timings['install_s']}s")
        # Processes the installer left behind (for example a gpg-agent from pacman-key) made a
        # normal `poweroff` wait ~90 s on session stop timeouts. The live ISO is disposable and
        # the target is already unmounted, so list them for diagnosis, sync and skip unit
        # shutdown; --force still kills processes and unmounts file systems.
        shell.run("ps -eo pid,user,args --forest > /run/vmh/results/leftover-ps.txt", 30)
        shell.run("sync", 60, check=True)
        t2 = time.monotonic()
        vm.child.sendline("systemctl poweroff --force")
        if not vm.wait_exit(POWEROFF_TIMEOUT):
            raise HarnessError("ISO guest did not power off")
        timings["poweroff_s"] = round(time.monotonic() - t2, 1)
    except BaseException:
        vm.screendump("screen-install-failure.ppm")
        raise
    finally:
        vm.kill()


def phase_boot(
    run_dir: Path, scenario: dict, wrong_password: bool, timings: dict, assertions: list
) -> None:
    """Boot the installed disk and run the assertions; results are appended to `assertions`
    so the caller can record them even when this phase raises."""
    sc = scenario["scenario"]
    creds = scenario["credentials"]
    timeout = float(sc["boot_timeout"])
    disk = run_dir / "disk.qcow2"
    args = firmware_args(sc, run_dir) + [
        "-drive", f"file={disk},if=virtio,format=qcow2,discard=unmap",
        "-boot", "c",
    ]
    user = creds["user"]
    user_pw = creds["user_password"] + ("-wrong" if wrong_password else "")
    t0 = time.monotonic()
    log(f"boot: booting installed disk ({sc['firmware']})")
    vm = Vm(run_dir, "boot", args)
    try:
        if creds.get("luks_passphrase"):
            unlock_luks(vm, creds["luks_passphrase"], timeout)
        idx = vm.expect(
            [r"login: "] + [p for p, _ in BOOT_FAILURE_PATTERNS],
            timeout, "serial login prompt on the installed system",
        )
        if idx > 0:
            # Let the firmware/kernel finish printing the error for the serial log.
            vm.child.expect([pexpect.TIMEOUT, pexpect.EOF], timeout=3)
            raise HarnessError(f"installed system failed to boot: {BOOT_FAILURE_PATTERNS[idx - 1][1]}")
        timings["boot_to_login_s"] = round(time.monotonic() - t0, 1)
        log(f"boot: login prompt after {timings['boot_to_login_s']}s")
        if sc.get("negative_login"):
            negative_login(vm, user, creds["user_password"])
        vm.child.sendline(user)
        vm.expect(r"[Pp]asswor[dt]: ", 30, "password prompt")
        vm.child.sendline(user_pw)
        idx = vm.expect(
            [r"Login incorrect", r"\$ $", r"\$ \x1b", r"\]\$ "], 60, "user shell after login"
        )
        if idx == 0:
            raise HarnessError(f"login as {user!r} rejected (Login incorrect)")
        vm.child.sendline("su -")
        vm.expect(r"[Pp]asswor[dt]: ", 30, "su password prompt")
        vm.child.sendline(creds["root_password"])
        idx = vm.expect(
            [r"Authentication failure", r"# $", r"# \x1b", r"\]# "], 60, "root shell after su"
        )
        if idx == 0:
            raise HarnessError("su - rejected the root password")
        shell = Shell(vm)
        shell.init_prompt()
        assertions.extend(run_assertions(shell, scenario.get("assert", [])))
        failed = [a for a in assertions if not a["ok"]]
        t1 = time.monotonic()
        vm.child.sendline("systemctl poweroff")
        powered_off = vm.wait_exit(POWEROFF_TIMEOUT)
        timings["boot_poweroff_s"] = round(time.monotonic() - t1, 1)
        timings["boot_phase_s"] = round(time.monotonic() - t0, 1)
        if failed:
            lines = [
                f"  - {a['name']}: cmd={a['cmd']!r} rc={a['rc']} expected "
                f"{a['expect_desc']}, got {a['output']!r}"
                for a in failed
            ]
            raise HarnessError("boot assertions failed:\n" + "\n".join(lines))
        if not powered_off:
            raise HarnessError(f"installed system did not power off within {POWEROFF_TIMEOUT}s")
    except BaseException:
        vm.screendump("screen-boot-failure.ppm")
        raise
    finally:
        vm.kill()


def negative_login(vm: Vm, user: str, password: str) -> None:
    """Log in once with a wrong password and require the rejection (scenario.negative_login).

    Proves the real login below is checked against the stored hash rather than accepting
    anything, for example after a mangled or empty password reached chpasswd.
    """
    vm.child.sendline(user)
    vm.expect(r"[Pp]asswor[dt]: ", 30, "password prompt (negative login)")
    vm.child.sendline(password + "-wrong")
    idx = vm.expect(
        [r"Login incorrect", r"\$ $", r"\$ \x1b", r"\]\$ "], 60, "rejection of a wrong password"
    )
    if idx != 0:
        raise HarnessError(f"login as {user!r} with a wrong password was accepted")
    vm.expect(r"login: ", 30, "login prompt after the rejected password")
    log("boot: wrong password rejected as expected")


def unlock_luks(vm: Vm, passphrase: str, timeout: float) -> None:
    """Type the LUKS passphrase on the VGA keyboard until the system reaches a login prompt.

    The passphrase prompt is only on the VGA console (the target kernel has no serial console),
    so we cannot see it. Typing is retried every 20 s; keystrokes arriving before the prompt
    land in an unread tty and are harmless.
    """
    deadline = time.monotonic() + timeout
    attempt = 0
    while time.monotonic() < deadline:
        idx = vm.child.expect([r"login: ", pexpect.TIMEOUT, pexpect.EOF], timeout=20)
        if idx == 0:
            # Re-arm so the caller's expect sees the prompt again.
            vm.child.sendline("")
            return
        if idx == 2:
            raise HarnessError("QEMU exited while waiting for LUKS unlock")
        attempt += 1
        log(f"boot: typing LUKS passphrase (attempt {attempt})")
        vm.sendkeys_text(passphrase)
    raise HarnessError(f"no login prompt within {timeout:.0f}s after LUKS unlock attempts")


def run_assertions(shell: Shell, specs: list) -> list:
    results = []
    for spec in specs:
        cmd = spec["cmd"]
        rc, out = shell.run(cmd, float(spec.get("timeout", 60)))
        out = out.strip()
        ok = True
        desc = []
        if "expect_rc" in spec or not any(k in spec for k in ("equals", "contains")):
            want_rc = int(spec.get("expect_rc", 0))
            desc.append(f"rc={want_rc}")
            ok &= rc == want_rc
        if "equals" in spec:
            desc.append(f"output == {spec['equals']!r}")
            ok &= out == spec["equals"]
        if "contains" in spec:
            desc.append(f"output contains {spec['contains']!r}")
            ok &= spec["contains"] in out
        results.append({
            "name": spec.get("name", cmd), "cmd": cmd, "rc": rc, "output": out,
            "ok": bool(ok), "expect_desc": " and ".join(desc),
        })
        log(f"assert {'PASS' if ok else 'FAIL'}: {spec.get('name', cmd)} (rc={rc}, out={out!r})")
    return results


# --------------------------------------------------------------------------- main


RUN_DIR_RE = re.compile(r"\d{8}T\d{6}Z-(?P<scenario>.+)")


def backing_run_dirs(run_dir: Path, runs: Path) -> set[Path]:
    """Run directories whose disk images back `run_dir/disk.qcow2` (a --boot-only overlay).

    Raises HarnessError when the chain cannot be read, so the caller can refuse to prune
    instead of guessing.
    """
    disk = run_dir / "disk.qcow2"
    if not disk.is_file():
        return set()
    # -U: read the header even if another process holds the image lock; nothing is written.
    p = subprocess.run(
        ["qemu-img", "info", "-U", "--backing-chain", "--output=json", str(disk)],
        capture_output=True, text=True, timeout=30,
    )
    if p.returncode != 0:
        raise HarnessError(f"qemu-img info failed for {disk}: {p.stderr.strip()}")
    found = set()
    for image in json.loads(p.stdout):
        backing = image.get("full-backing-filename") or image.get("backing-filename")
        if not backing:
            continue
        parent = Path(backing).resolve().parent
        if parent.parent == runs.resolve():
            found.add(parent)
    return found


def is_overlay(run_dir: Path) -> bool:
    """True when run_dir/disk.qcow2 is a --boot-only overlay (it has a backing file)."""
    disk = run_dir / "disk.qcow2"
    if not disk.is_file():
        return False
    p = subprocess.run(
        ["qemu-img", "info", "-U", "--output=json", str(disk)],
        capture_output=True, text=True, timeout=30,
    )
    if p.returncode != 0:
        raise HarnessError(f"qemu-img info failed for {disk}: {p.stderr.strip()}")
    return bool(json.loads(p.stdout).get("backing-filename"))


def prune_old_runs(
    scenario_name: str, keep: Path, runs: Path | None = None, overlays_only: bool = False
) -> list[Path]:
    """Keep only the newest run directory per scenario (disk images are several GiB).

    Never removes `keep`, a directory with a `KEEP` file, or any directory whose disk backs
    (directly or through a chain) an overlay in a directory that stays. With
    `overlays_only` (a --boot-only run) only other overlays are removed: a boot-only run of
    an older install must not delete the scenario's newest install. Returns what was removed.
    """
    runs = runs or SCRATCH_ROOT / "runs"
    runs_real = runs.resolve()
    entries = [d for d in runs.iterdir() if RUN_DIR_RE.fullmatch(d.name) and d.is_dir()]
    # A symlinked run (e.g. an archived run linked back in) points outside the scratch root:
    # never delete it or its target, but still protect what its overlay is backed by.
    linked = {d.resolve() for d in entries if d.is_symlink()}
    all_dirs = {
        d.resolve() for d in entries
        if not d.is_symlink() and d.resolve().parent == runs_real
    }
    candidates = {
        d for d in all_dirs
        if RUN_DIR_RE.fullmatch(d.name).group("scenario") == scenario_name
        and d != keep.resolve() and not (d / "KEEP").exists()
    }
    try:
        if overlays_only:
            candidates = {d for d in candidates if is_overlay(d)}
        retained = (all_dirs - candidates) | linked
        pending = list(retained)
        while pending:
            for parent in backing_run_dirs(pending.pop(), runs):
                if parent in candidates:
                    candidates.discard(parent)
                    retained.add(parent)
                    pending.append(parent)
    except (HarnessError, subprocess.TimeoutExpired, ValueError) as e:
        log(f"retention: not pruning, cannot read backing chains: {e}")
        return []
    for d in sorted(candidates):
        assert d.parent == runs_real and not d.is_symlink(), d
        shutil.rmtree(d, ignore_errors=True)
        log(f"retention: removed {d}")
    return sorted(candidates)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    ap.add_argument("scenario", help="scenario name (dev/vm/scenarios/<name>.toml) or path")
    ap.add_argument("--binary", type=Path, help="archinstall-rs binary to test (install phase)")
    ap.add_argument("--iso", type=Path, default=DEFAULT_ISO)
    ap.add_argument(
        "--boot-only", type=Path, metavar="RUN_DIR",
        help="skip the install phase; boot a qcow2 overlay of RUN_DIR's installed disk",
    )
    ap.add_argument(
        "--wrong-password", action="store_true",
        help="harness self-test: log in with a wrong user password (boot phase must fail)",
    )
    ap.add_argument("--install-only", action="store_true", help="stop after the install phase")
    ap.add_argument("--keep-old-runs", action="store_true", help="do not prune older runs")
    opts = ap.parse_args()

    signal.signal(signal.SIGTERM, _on_signal)
    signal.signal(signal.SIGHUP, _on_signal)

    # Validate everything that needs no VM before creating the run directory, so a typo can
    # neither leave an empty run behind nor trigger pruning.
    try:
        scenario = load_scenario(opts.scenario)
        boot_src = None
        if opts.boot_only:
            boot_src = opts.boot_only.resolve()
            if not (boot_src / "disk.qcow2").is_file():
                raise HarnessError(f"--boot-only: {boot_src}/disk.qcow2 not found")
        else:
            if not opts.binary or not opts.binary.is_file():
                raise HarnessError("--binary <path> is required for the install phase")
            if not opts.iso.is_file():
                raise HarnessError(f"ISO not found: {opts.iso}")
        missing = [t for t in ("qemu-system-x86_64", "qemu-img", "bsdtar") if not shutil.which(t)]
        if missing:
            raise HarnessError(f"missing host tools: {', '.join(missing)}")
    except HarnessError as e:
        log(f"FAILED: {e}")
        print("VMH_RESULT " + json.dumps({"ok": False, "error": str(e), "run_dir": None}),
              flush=True)
        return 2
    name = scenario["scenario"]["name"]
    stamp = _dt.datetime.now(_dt.UTC).strftime("%Y%m%dT%H%M%SZ")
    run_dir = SCRATCH_ROOT / "runs" / f"{stamp}-{name}"
    run_dir.mkdir(parents=True)
    log(f"scenario {name} -> {run_dir}")

    result: dict = {
        "scenario": name, "run_dir": str(run_dir), "phases": {}, "timings": {},
        "ok": False, "error": None, "failed_phase": None,
    }
    timings = result["timings"]
    assertions: list = []
    phase = "boot" if boot_src else "install"
    t_start = time.monotonic()
    try:
        if boot_src:
            src = boot_src
            # Overlay keeps the source install pristine for further boot-only runs.
            subprocess.run(
                ["qemu-img", "create", "-q", "-f", "qcow2", "-F", "qcow2",
                 "-b", str(src / "disk.qcow2"), str(run_dir / "disk.qcow2")],
                check=True,
            )
            if (src / "OVMF_VARS.4m.fd").is_file():
                shutil.copyfile(src / "OVMF_VARS.4m.fd", run_dir / "OVMF_VARS.4m.fd")
            result["phases"]["install"] = f"skipped (boot-only from {src})"
        else:
            phase_install(run_dir, scenario, opts.binary.resolve(), opts.iso, timings)
            result["phases"]["install"] = "pass"
        if scenario.get("install", {}).get("expect_refusal"):
            result["phases"]["install"] = "pass (refused as expected)"
        elif scenario.get("install", {}).get("expect_install_failure"):
            result["phases"]["install"] = "pass (failed as expected)"
        elif not opts.install_only:
            phase = "boot"
            phase_boot(run_dir, scenario, opts.wrong_password, timings, assertions)
            result["phases"]["boot"] = "pass"
        result["ok"] = True
    except (HarnessError, Terminated, subprocess.CalledProcessError) as e:
        result["error"] = str(e)
        log(f"FAILED ({phase}): {e}")
    except KeyboardInterrupt:
        result["error"] = "interrupted"
        log(f"FAILED ({phase}): interrupted")
    except Exception as e:  # noqa: BLE001 -- unexpected errors must still reach result.json
        result["error"] = f"unexpected {type(e).__name__}: {e}"
        (run_dir / "harness-traceback.txt").write_text(traceback.format_exc())
        log(f"FAILED ({phase}): {result['error']} (traceback in harness-traceback.txt)")
    finally:
        if not result["ok"]:
            result["failed_phase"] = phase
            result["phases"].setdefault(phase, "fail")
        if assertions:
            result["assertions"] = assertions
        timings["total_s"] = round(time.monotonic() - t_start, 1)
        (run_dir / "result.json").write_text(json.dumps(result, indent=2) + "\n")
        # An install run replaces older installs only once its own install passed; a failed
        # attempt must not destroy the last good disk. Boot-only runs are cheap overlays and
        # are always pruned (their backing installs are protected by prune_old_runs).
        install_ok = result["phases"].get("install") == "pass"
        if not opts.keep_old_runs and (boot_src or install_ok):
            prune_old_runs(name, run_dir, overlays_only=bool(boot_src))
        print("VMH_RESULT " + json.dumps(
            {k: result[k] for k in ("scenario", "ok", "error", "failed_phase", "timings",
                                    "run_dir")}
        ), flush=True)
    return 0 if result["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
