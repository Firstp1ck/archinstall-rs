#!/usr/bin/env python3
"""Tests for run retention (`prune_old_runs`) against real qcow2 backing chains. No VM.

    python3 dev/vm/test_retention.py

Uses a temporary runs directory under /mnt/SSD_NVME_4TB/Development/Build/tmp and qemu-img.
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import run_scenario as rs  # noqa: E402

TMP_PARENT = Path("/mnt/SSD_NVME_4TB/Development/Build/tmp")


class RetentionTest(unittest.TestCase):
    def setUp(self):
        TMP_PARENT.mkdir(parents=True, exist_ok=True)
        self._tmp = tempfile.TemporaryDirectory(prefix="vmh-retention-", dir=TMP_PARENT)
        self.runs = Path(self._tmp.name) / "runs"
        self.runs.mkdir()

    def tearDown(self):
        self._tmp.cleanup()

    def run_dir(self, stamp: str, scenario: str, backing: Path | None = None,
                keep: bool = False) -> Path:
        d = self.runs / f"20261130T{stamp}Z-{scenario}"
        d.mkdir()
        cmd = ["qemu-img", "create", "-q", "-f", "qcow2"]
        if backing:
            cmd += ["-F", "qcow2", "-b", str(backing / "disk.qcow2")]
        subprocess.run(cmd + [str(d / "disk.qcow2"), "16M"], check=True)
        if keep:
            (d / "KEEP").touch()
        return d

    def prune(self, scenario: str, keep: Path) -> list[Path]:
        return rs.prune_old_runs(scenario, keep, self.runs)

    def test_keeps_newest_and_keep_marker_only(self):
        old = self.run_dir("000001", "ext4-grub-uefi")
        kept = self.run_dir("000002", "ext4-grub-uefi", keep=True)
        new = self.run_dir("000003", "ext4-grub-uefi")
        self.assertEqual(self.prune("ext4-grub-uefi", new), [old.resolve()])
        self.assertTrue(kept.exists() and new.exists())
        self.assertFalse(old.exists())

    def test_exact_scenario_name(self):
        other = self.run_dir("000001", "selftest-ext4-grub-uefi")
        old = self.run_dir("000002", "ext4-grub-uefi")
        new = self.run_dir("000003", "ext4-grub-uefi")
        (self.runs / "notes-ext4-grub-uefi").mkdir()
        self.prune("ext4-grub-uefi", new)
        self.assertTrue(other.exists(), "a scenario whose name ends in -<name> was pruned")
        self.assertTrue((self.runs / "notes-ext4-grub-uefi").exists())
        self.assertFalse(old.exists())

    def test_backing_of_retained_overlay_survives(self):
        base = self.run_dir("000001", "ext4-grub-uefi")
        overlay = self.run_dir("000002", "selftest", backing=base, keep=True)
        new = self.run_dir("000003", "ext4-grub-uefi")
        self.assertEqual(self.prune("ext4-grub-uefi", new), [])
        self.assertTrue(base.exists())
        out = subprocess.run(["qemu-img", "check", "-q", str(overlay / "disk.qcow2")])
        self.assertEqual(out.returncode, 0)

    def test_backing_chain_protected_transitively(self):
        base = self.run_dir("000001", "a")
        mid = self.run_dir("000002", "b", backing=base)
        self.run_dir("000003", "c", backing=mid)  # newest c: retained
        new_b = self.run_dir("000004", "b")
        new_a = self.run_dir("000005", "a")
        self.assertEqual(self.prune("b", new_b), [])
        self.assertEqual(self.prune("a", new_a), [])
        self.assertTrue(base.exists() and mid.exists())

    def test_boot_only_overlays_pruned_but_backing_kept(self):
        base = self.run_dir("000001", "ext4-grub-uefi")
        old = self.run_dir("000002", "selftest", backing=base)
        new = self.run_dir("000003", "selftest", backing=base)
        self.assertEqual(self.prune("selftest", new), [old.resolve()])
        self.assertTrue(base.exists())

    def test_boot_only_run_never_removes_an_install(self):
        old_install = self.run_dir("000001", "ext4-grub-uefi")
        new_install = self.run_dir("000002", "ext4-grub-uefi")
        old_overlay = self.run_dir("000003", "ext4-grub-uefi", backing=new_install)
        overlay = self.run_dir("000004", "ext4-grub-uefi", backing=old_install)
        removed = rs.prune_old_runs("ext4-grub-uefi", overlay, self.runs, overlays_only=True)
        self.assertEqual(removed, [old_overlay.resolve()])
        self.assertTrue(old_install.exists() and new_install.exists())

    def test_symlinked_run_and_its_target_survive(self):
        # An archived run outside runs/, linked back in under a matching run name.
        archive = Path(self._tmp.name) / "archive" / "20261130T000001Z-ext4-grub-uefi"
        archive.mkdir(parents=True)
        (archive / "sentinel").write_text("keep me")
        link = self.runs / archive.name
        link.symlink_to(archive, target_is_directory=True)
        new = self.run_dir("000002", "ext4-grub-uefi")
        self.assertEqual(self.prune("ext4-grub-uefi", new), [])
        self.assertTrue(link.is_symlink())
        self.assertEqual((archive / "sentinel").read_text(), "keep me")

    def test_install_backing_a_symlinked_overlay_survives(self):
        base = self.run_dir("000001", "ext4-grub-uefi")
        archive = Path(self._tmp.name) / "archive" / "20261130T000002Z-selftest"
        archive.mkdir(parents=True)
        subprocess.run(["qemu-img", "create", "-q", "-f", "qcow2", "-F", "qcow2", "-b",
                        str(base / "disk.qcow2"), str(archive / "disk.qcow2"), "16M"], check=True)
        (self.runs / archive.name).symlink_to(archive, target_is_directory=True)
        new = self.run_dir("000003", "ext4-grub-uefi")
        self.assertEqual(self.prune("ext4-grub-uefi", new), [])
        self.assertTrue(base.exists())

    def test_unreadable_chain_prunes_nothing(self):
        old = self.run_dir("000001", "a")
        broken = self.run_dir("000002", "b")
        (broken / "disk.qcow2").write_bytes(b"not a qcow2 image")
        (broken / "disk.qcow2").chmod(0)
        new = self.run_dir("000003", "a")
        removed = self.prune("a", new)
        (broken / "disk.qcow2").chmod(0o644)
        self.assertEqual(removed, [])
        self.assertTrue(old.exists())


if __name__ == "__main__":
    unittest.main(verbosity=2)
