import plistlib
import tempfile
import unittest
from pathlib import Path
from resolve_vscode_macos import resolve


class MacBundle(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        # resolve() canonicalises its root, and on macOS the temporary directory
        # lives under /var, which is a symlink to /private/var.
        self.root = Path(scratch.name).resolve()
        self.contents = self.root / "Visual Studio Code.app" / "Contents"
        self.macos = self.contents / "MacOS"
        self.macos.mkdir(parents=True)
        self.meta = dict(CFBundleIdentifier="com.microsoft.VSCode", CFBundlePackageType="APPL",
                         CFBundleShortVersionString="1.151.1", CFBundleExecutable="Code")

    def write_meta(self, fmt=plistlib.FMT_XML):
        (self.contents / "Info.plist").write_bytes(plistlib.dumps(self.meta, fmt=fmt))

    def executable(self, name):
        path = self.macos / name
        path.touch()
        path.chmod(0o755)
        return path

    def test_both_real_names_and_plist_formats(self):
        for name, fmt in (("Code", plistlib.FMT_BINARY), ("Electron", plistlib.FMT_XML)):
            with self.subTest(name=name):
                self.meta["CFBundleExecutable"] = name
                self.write_meta(fmt)
                exe = self.executable(name)
                self.assertEqual(resolve(self.root, "1.151.1"), exe.resolve(strict=True))

    def test_canonical_temp_root_alias(self):
        self.write_meta()
        exe = self.executable("Code")
        alias = self.root / "alias"
        alias.symlink_to(self.root, target_is_directory=True)
        self.assertEqual(resolve(alias, "1.151.1"), exe.resolve(strict=True))

    def test_rejects_missing_declared_entry_even_when_old_binary_exists(self):
        self.executable("Electron")
        self.write_meta()
        with self.assertRaises(ValueError):
            resolve(self.root, "1.151.1")

    def test_rejects_bad_components(self):
        for value in ("../Code", "/bin/sh", "A\\B", "\nCode", ".", "..", "", 3):
            with self.subTest(value=value):
                self.meta["CFBundleExecutable"] = value
                self.write_meta()
                with self.assertRaises(ValueError):
                    resolve(self.root, "1.151.1")

    def test_checks_version_bundle_type_and_identity(self):
        self.executable("Code")
        for key in ("CFBundleShortVersionString", "CFBundleIdentifier", "CFBundlePackageType"):
            with self.subTest(key=key):
                old = self.meta[key]
                self.meta[key] = "other"
                self.write_meta()
                with self.assertRaises(ValueError):
                    resolve(self.root, "1.151.1")
                self.meta[key] = old

    def test_rejects_symlink_and_non_executable(self):
        self.write_meta()
        outside = self.root / "outside"
        outside.touch()
        outside.chmod(0o755)
        path = self.macos / "Code"
        path.symlink_to(outside)
        with self.assertRaises(ValueError):
            resolve(self.root, "1.151.1")
        path.unlink()
        path.touch()
        with self.assertRaises(ValueError):
            resolve(self.root, "1.151.1")
