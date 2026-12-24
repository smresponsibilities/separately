"""Find the main executable of the official, extracted stable VS Code.app."""
import argparse
import os
from pathlib import Path
import plistlib


def resolve(root: Path, version: str) -> Path:
    root = root.resolve(strict=True)
    bundle = root / "Visual Studio Code.app"
    contents = bundle / "Contents"
    macos = contents / "MacOS"
    info = contents / "Info.plist"
    if any(path.is_symlink() for path in (bundle, contents, macos, info)):
        raise ValueError("unexpected symlink in VS Code bundle metadata or executable directory")
    with info.open("rb") as file:
        meta = plistlib.load(file)
    if (not isinstance(meta, dict) or meta.get("CFBundleIdentifier") != "com.microsoft.VSCode"
            or meta.get("CFBundlePackageType") != "APPL"
            or meta.get("CFBundleShortVersionString") != version):
        raise ValueError("expected the official stable VS Code bundle and requested version")
    name = meta.get("CFBundleExecutable")
    if (not isinstance(name, str) or name in {"", ".", ".."} or "/" in name or "\\" in name
            or any(ord(char) < 32 or ord(char) == 127 for char in name)):
        raise ValueError("CFBundleExecutable must be a single filename")
    executable = macos / name
    if executable.is_symlink() or not executable.is_file() or not os.access(executable, os.X_OK):
        raise ValueError("declared VS Code main executable is missing or not a regular executable")
    return executable


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("version")
    args = parser.parse_args()
    try:
        print(resolve(args.root, args.version))
    except (OSError, ValueError, plistlib.InvalidFileException) as error:
        parser.exit(1, f"VS Code bundle resolution failed: {error}\n")
