#!/usr/bin/env python3
"""Resolve, download and extract real desktop apps for the adversarial probe gauntlet."""

import argparse
import csv
import hashlib
import json
import os
import plistlib
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.parse
import urllib.request
import zipfile
from pathlib import Path

USER_AGENT = "separately-gauntlet/1"
GITHUB_API = "https://api.github.com/repos"


def host_os():
    system = platform.system().lower()
    if system == "darwin":
        return "macos"
    if system == "windows":
        return "windows"
    return "linux"


def is_arm64():
    return platform.machine().lower() in ("arm64", "aarch64")


def request_json(url):
    headers = {
        "User-Agent": USER_AGENT,
        "Accept": "application/vnd.github+json",
    }
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if token and url.startswith("https://api.github.com/"):
        headers["Authorization"] = "Bearer " + token
    request = urllib.request.Request(url, headers=headers)
    last_error = None
    for _ in range(3):
        try:
            with urllib.request.urlopen(request, timeout=60) as response:
                return json.loads(response.read().decode("utf-8"))
        except Exception as error:  # noqa: BLE001 - retry transient failures
            last_error = error
    raise RuntimeError("GET %s failed: %s" % (url, last_error))


def request_text(url):
    headers = {"User-Agent": USER_AGENT}
    request = urllib.request.Request(url, headers=headers)
    with urllib.request.urlopen(request, timeout=60) as response:
        return response.read().decode("utf-8", errors="replace")


def github_release(repo):
    release = request_json("%s/%s/releases/latest" % (GITHUB_API, repo))
    if not release.get("tag_name") or not release.get("assets"):
        raise RuntimeError("GitHub release for %s has no tag/assets" % repo)
    return release


def release_version(release):
    tag = str(release["tag_name"]).strip()
    if tag.startswith("v"):
        tag = tag[1:]
    return tag


def pick_asset(assets, predicates, label):
    for predicate in predicates:
        matches = [
            asset
            for asset in assets
            if predicate(str(asset.get("name", "")))
        ]
        if matches:
            matches.sort(key=lambda asset: str(asset["name"]))
            return matches[0]
    names = ", ".join(sorted(str(asset.get("name")) for asset in assets))
    raise RuntimeError("no %s asset found; available: %s" % (label, names))


def quote_url_filename(url):
    head, _, tail = url.rpartition("/")
    return head + "/" + urllib.parse.quote(tail)


def libreoffice_stable_version():
    text = request_text("https://download.documentfoundation.org/libreoffice/stable/")
    versions = re.findall(r'href="([0-9]+\.[0-9]+\.[0-9]+)/"', text)
    if not versions:
        raise RuntimeError("could not resolve LibreOffice stable version")

    def key(value):
        return tuple(int(part) for part in value.split("."))

    return sorted(set(versions), key=key)[-1]


def resolve_manifest():
    os_name = host_os()
    arch = "arm64" if is_arm64() else "x64"
    apps = {}

    firefox = request_json(
        "https://product-details.mozilla.org/1.0/firefox_versions.json"
    )
    firefox_version = str(firefox["LATEST_FIREFOX_VERSION"])
    if os_name == "linux":
        firefox_url = (
            "https://archive.mozilla.org/pub/firefox/releases/%s/linux-x86_64/en-US/"
            "firefox-%s.tar.xz" % (firefox_version, firefox_version)
        )
        firefox_extractor = "tar"
    elif os_name == "windows":
        firefox_url = (
            "https://archive.mozilla.org/pub/firefox/releases/%s/win64/en-US/"
            "Firefox%%20Setup%%20%s.msi" % (firefox_version, firefox_version)
        )
        firefox_extractor = "msi"
    else:
        firefox_url = (
            "https://archive.mozilla.org/pub/firefox/releases/%s/mac/en-US/"
            "Firefox%%20%s.dmg" % (firefox_version, firefox_version)
        )
        firefox_extractor = "dmg"
    apps["firefox"] = {
        "name": "Firefox",
        "version": firefox_version,
        "url": firefox_url,
        "extractor": firefox_extractor,
        "target_names": ["firefox"],
    }

    telegram = github_release("telegramdesktop/tdesktop")
    telegram_version = release_version(telegram)
    if os_name == "linux":
        asset = pick_asset(
            telegram["assets"],
            [
                lambda n: n.startswith("td-setup-linux-x64-") and n.endswith(".tar.xz"),
                lambda n: n.startswith("tsetup.") and n.endswith(".tar.xz"),
            ],
            "Telegram Linux x64 tar.xz",
        )
        telegram_extractor = "tar"
    elif os_name == "windows":
        asset = pick_asset(
            telegram["assets"],
            [
                lambda n: n.startswith("td-portable-win-x64-") and n.endswith(".zip"),
                lambda n: n.startswith("tportable-x64") and n.endswith(".zip"),
            ],
            "Telegram Windows x64 portable zip",
        )
        telegram_extractor = "zip"
    else:
        asset = pick_asset(
            telegram["assets"],
            [lambda n: n.startswith("td-setup-mac-") and n.endswith(".dmg")],
            "Telegram macOS dmg",
        )
        telegram_extractor = "dmg"
    apps["telegram"] = {
        "name": "Telegram Desktop",
        "version": telegram_version,
        "url": asset["browser_download_url"],
        "extractor": telegram_extractor,
        "target_names": ["Telegram", "telegram-desktop"],
    }

    keepass = github_release("keepassxreboot/keepassxc")
    keepass_version = release_version(keepass)
    if os_name == "linux":
        asset = pick_asset(
            keepass["assets"],
            [
                lambda n: n.startswith("KeePassXC-%s-" % keepass_version)
                and "x86_64" in n
                and n.endswith(".AppImage"),
                lambda n: n.startswith("KeePassXC-") and n.endswith("-x86_64.AppImage"),
            ],
            "KeePassXC Linux x86_64 AppImage",
        )
        keepass_extractor = "appimage"
    elif os_name == "windows":
        asset = pick_asset(
            keepass["assets"],
            [
                lambda n: n.startswith("KeePassXC-%s-" % keepass_version)
                and "x64" in n
                and n.endswith(".zip"),
                lambda n: n.startswith("KeePassXC-") and n.endswith("-x64.zip"),
            ],
            "KeePassXC Windows x64 zip",
        )
        keepass_extractor = "zip"
    else:
        mac_arch = "arm64" if is_arm64() else "x86_64"
        asset = pick_asset(
            keepass["assets"],
            [
                lambda n: n.startswith("KeePassXC-%s-" % keepass_version)
                and mac_arch in n
                and n.endswith(".dmg"),
                lambda n: n.startswith("KeePassXC-")
                and mac_arch in n
                and n.endswith(".dmg"),
            ],
            "KeePassXC macOS %s dmg" % mac_arch,
        )
        keepass_extractor = "dmg"
    apps["keepassxc"] = {
        "name": "KeePassXC",
        "version": keepass_version,
        "url": asset["browser_download_url"],
        "extractor": keepass_extractor,
        "target_names": ["keepassxc", "KeePassXC"],
    }

    libreoffice_version = libreoffice_stable_version()
    if os_name == "linux":
        apps["libreoffice"] = {
            "name": "LibreOffice",
            "version": "apt",
            "url": "",
            "extractor": "system",
            "target_names": ["soffice", "libreoffice"],
        }
    elif os_name == "windows":
        filename = "LibreOffice_%s_Win_x86-64.msi" % libreoffice_version
        apps["libreoffice"] = {
            "name": "LibreOffice",
            "version": libreoffice_version,
            "url": "https://download.documentfoundation.org/libreoffice/stable/"
            "%s/win/x86_64/%s" % (libreoffice_version, filename),
            "extractor": "msi",
            "target_names": ["soffice"],
        }
    else:
        mac_arch = "aarch64" if is_arm64() else "x86_64"
        filename = "LibreOffice_%s_MacOS_%s.dmg" % (libreoffice_version, mac_arch)
        apps["libreoffice"] = {
            "name": "LibreOffice",
            "version": libreoffice_version,
            "url": "https://download.documentfoundation.org/libreoffice/stable/"
            "%s/mac/%s/%s" % (libreoffice_version, mac_arch, filename),
            "extractor": "dmg",
            "target_names": ["soffice"],
        }

    obsidian = github_release("obsidianmd/obsidian-releases")
    obsidian_version = release_version(obsidian)
    if os_name == "linux":
        asset = pick_asset(
            obsidian["assets"],
            [
                lambda n: n == "Obsidian-%s.AppImage" % obsidian_version,
                lambda n: n.startswith("Obsidian-")
                and "arm64" not in n
                and n.endswith(".AppImage"),
            ],
            "Obsidian Linux x64 AppImage",
        )
        obsidian_extractor = "appimage"
    elif os_name == "windows":
        asset = pick_asset(
            obsidian["assets"],
            [
                lambda n: n == "Obsidian-%s.exe" % obsidian_version,
                lambda n: n.startswith("Obsidian-") and n.endswith(".exe"),
            ],
            "Obsidian Windows installer",
        )
        obsidian_extractor = "nsis"
    else:
        asset = pick_asset(
            obsidian["assets"],
            [
                lambda n: n == "Obsidian-%s.dmg" % obsidian_version,
                lambda n: n.startswith("Obsidian-") and n.endswith(".dmg"),
            ],
            "Obsidian macOS dmg",
        )
        obsidian_extractor = "dmg"
    apps["obsidian"] = {
        "name": "Obsidian",
        "version": obsidian_version,
        "url": asset["browser_download_url"],
        "extractor": obsidian_extractor,
        "target_names": ["obsidian", "Obsidian"],
    }

    key_payload = {
        "os": os_name,
        "arch": arch,
        "apps": {
            app_id: {"version": entry["version"], "url": entry["url"]}
            for app_id, entry in sorted(apps.items())
        },
    }
    digest = hashlib.sha256(
        json.dumps(key_payload, sort_keys=True).encode("utf-8")
    ).hexdigest()[:24]
    return {
        "schema": 1,
        "os": os_name,
        "arch": arch,
        "cache_key": digest,
        "apps": apps,
    }


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def download(url, destination):
    destination.parent.mkdir(parents=True, exist_ok=True)
    if destination.is_file() and destination.stat().st_size > 1024:
        return
    partial = destination.with_name(destination.name + ".part")
    request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    last_error = None
    for _ in range(3):
        try:
            with urllib.request.urlopen(request, timeout=180) as response:
                with open(partial, "wb") as handle:
                    shutil.copyfileobj(response, handle, length=1024 * 1024)
            partial.replace(destination)
            return
        except Exception as error:  # noqa: BLE001 - retry transient failures
            last_error = error
            if partial.exists():
                partial.unlink()
    raise RuntimeError("download %s failed: %s" % (url, last_error))


def run_command(command, cwd=None):
    completed = subprocess.run(
        command,
        cwd=str(cwd) if cwd else None,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    if completed.returncode != 0:
        raise RuntimeError(
            "command %s failed (%s):\n%s"
            % (" ".join(map(str, command)), completed.returncode, completed.stdout)
        )
    return completed.stdout


def find_seven_zip():
    found = shutil.which("7z") or shutil.which("7za")
    if found:
        return found
    for candidate in (
        r"C:\Program Files\7-Zip\7z.exe",
        r"C:\Program Files (x86)\7-Zip\7z.exe",
    ):
        if Path(candidate).is_file():
            return candidate
    return None


def find_file(root, names, executable_only=False):
    looked = [name.lower() for name in names]
    matches = []
    for path in root.rglob("*"):
        if not path.is_file():
            continue
        if path.name.lower() not in looked:
            continue
        if executable_only and os.name != "nt" and not os.access(path, os.X_OK):
            continue
        matches.append(path)
    if not matches:
        return None

    def rank(path):
        lowered = path.name.lower()
        try:
            index = looked.index(lowered)
        except ValueError:
            index = len(looked)
        return (index, len(path.parts), str(path).lower())

    matches.sort(key=rank)
    return matches[0]


def extract_tar(archive, destination):
    destination.mkdir(parents=True, exist_ok=True)
    run_command(["tar", "-xf", str(archive), "-C", str(destination)])


def extract_zip(archive, destination):
    destination.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(archive) as bundle:
        bundle.extractall(destination)


def extract_dmg(archive, destination):
    destination.parent.mkdir(parents=True, exist_ok=True)
    mount = Path(tempfile.mkdtemp(prefix="separately-dmg-"))
    try:
        run_command(
            [
                "hdiutil",
                "attach",
                "-nobrowse",
                "-readonly",
                "-noautoopen",
                "-mountpoint",
                str(mount),
                str(archive),
            ]
        )
        apps = sorted(
            child for child in mount.iterdir() if child.suffix.lower() == ".app"
        )
        if not apps:
            apps = sorted(mount.rglob("*.app"))
        if not apps:
            raise RuntimeError("no .app bundle found in %s" % archive)
        target = destination / apps[0].name
        if target.exists():
            shutil.rmtree(target)
        shutil.copytree(apps[0], target, symlinks=True)
        return target
    finally:
        subprocess.run(
            ["hdiutil", "detach", str(mount), "-force"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        )
        shutil.rmtree(mount, ignore_errors=True)


def extract_appimage(archive, destination):
    destination.mkdir(parents=True, exist_ok=True)
    os.chmod(archive, 0o755)
    run_command([str(archive), "--appimage-extract"], cwd=destination)
    extracted = destination / "squashfs-root"
    if not extracted.is_dir():
        raise RuntimeError("AppImage extraction produced no squashfs-root")
    return extracted


def tree_stats(root):
    count = 0
    size = 0
    for path in root.rglob("*"):
        try:
            if path.is_file():
                count += 1
                size += path.stat().st_size
        except OSError:
            pass
    return count, size


def extract_msi(archive, destination, names):
    destination.mkdir(parents=True, exist_ok=True)
    errors = []
    try:
        run_command(
            [
                "msiexec",
                "/a",
                str(archive),
                "/qn",
                "TARGETDIR=%s" % destination,
            ]
        )
    except Exception as error:
        errors.append(str(error))
    deadline = time.time() + 60
    empty_since = None
    while time.time() < deadline:
        found = find_file(destination, names, executable_only=False)
        if found:
            stable_since = time.time()
            previous = tree_stats(destination)
            while time.time() - stable_since < 1.5:
                time.sleep(0.5)
                current = tree_stats(destination)
                if current != previous:
                    previous = current
                    stable_since = time.time()
            return found
        has_any = next(destination.rglob("*"), None) is not None
        if not has_any:
            if empty_since is None:
                empty_since = time.time()
            elif time.time() - empty_since > 5:
                break
        else:
            empty_since = None
        time.sleep(1)
    seven = find_seven_zip()
    if seven:
        try:
            run_command([seven, "x", "-y", "-o%s" % destination, str(archive)])
        except Exception as error:
            errors.append(str(error))
        for _ in range(2):
            nested = list(destination.rglob("*.cab")) + list(
                destination.rglob("*.msi")
            )
            nested = [
                item
                for item in nested
                if item.resolve() != archive.resolve()
            ]
            if not nested:
                break
            for nested_file in nested:
                nested_dir = nested_file.parent / (
                    nested_file.stem + "-extracted"
                )
                try:
                    run_command(
                        [seven, "x", "-y", "-o%s" % nested_dir, str(nested_file)]
                    )
                except Exception:
                    pass
            found = find_file(destination, names, executable_only=False)
            if found:
                return found
    try:
        run_command(["msiexec", "/i", str(archive), "/qn", "/norestart"])
    except Exception as error:
        errors.append(str(error))
    roots = [
        r"C:\Program Files",
        r"C:\Program Files (x86)",
        os.environ.get("LOCALAPPDATA", ""),
    ]
    for root in roots:
        if root and Path(root).is_dir():
            found = find_file(Path(root), names, executable_only=False)
            if found:
                return found
    sample = []
    if destination.is_dir():
        sample = [
            str(path)
            for path in sorted(destination.rglob("*"))[:20]
        ]
    raise RuntimeError(
        "MSI extraction failed for %s (errors: %s; sample: %s)"
        % (archive, " | ".join(errors), sample)
    )


def extract_nsis(archive, destination):
    destination.mkdir(parents=True, exist_ok=True)
    seven = find_seven_zip()
    if seven:
        try:
            run_command([seven, "x", "-y", "-o%s" % destination, str(archive)])
        except Exception:
            pass
    found = find_file(destination, ["Obsidian.exe"], executable_only=False)
    if found:
        return destination
    # Last-resort silent install, then locate the installed executable.
    subprocess.run([str(archive), "/S"], check=False)
    local = os.environ.get("LOCALAPPDATA")
    if local and Path(local).is_dir():
        installed = find_file(Path(local), ["Obsidian.exe"])
        if installed:
            return installed.parent.parent
    raise RuntimeError("could not extract Obsidian installer %s" % archive)


def macos_bundle_executable(bundle):
    plist_path = bundle / "Contents" / "Info.plist"
    name = None
    if plist_path.is_file():
        with open(plist_path, "rb") as handle:
            plist = plistlib.load(handle)
        name = plist.get("CFBundleExecutable")
    macos_dir = bundle / "Contents" / "MacOS"
    if name:
        candidate = macos_dir / name
        if candidate.is_file():
            return candidate
    for candidate in sorted(macos_dir.iterdir()):
        if candidate.is_file():
            return candidate
    raise RuntimeError("no executable inside %s" % bundle)


def system_libreoffice():
    binary = shutil.which("soffice") or shutil.which("libreoffice")
    if not binary:
        for candidate in (
            "/usr/lib/libreoffice/program/soffice",
            "/usr/bin/soffice",
            "/usr/bin/libreoffice",
        ):
            if Path(candidate).is_file():
                binary = candidate
                break
    if not binary:
        raise RuntimeError(
            "LibreOffice is not installed; install libreoffice-core and libreoffice-writer"
        )
    version = ""
    if shutil.which("dpkg-query"):
        try:
            version = run_command(
                ["dpkg-query", "-W", "-f=${Version}", "libreoffice-core"]
            ).strip()
        except Exception:
            version = ""
    if not version:
        output = run_command([binary, "--version"])
        match = re.search(r"LibreOffice\s+([^\s]+)", output)
        version = match.group(1) if match else output.strip().splitlines()[0]
    return binary, version


def install_app(app_id, entry, cache_dir, install_dir, out_dir):
    destination = install_dir / app_id
    marker = destination / "binary.txt"
    binary = None
    version = str(entry.get("version", "unknown"))
    archive_sha = None

    if entry["extractor"] == "system":
        binary, version = system_libreoffice()
    else:
        if marker.is_file():
            candidate = Path(marker.read_text(encoding="utf-8").strip())
            if candidate.exists():
                binary = str(candidate)
        if binary is None:
            destination.mkdir(parents=True, exist_ok=True)
            filename = Path(urllib.parse.unquote(entry["url"])).name
            archive = cache_dir / app_id / filename
            download(entry["url"], archive)
            archive_sha = sha256_file(archive)
            extract_dir = destination / "extract"
            if extract_dir.exists():
                shutil.rmtree(extract_dir)
            extractor = entry["extractor"]
            executable_only = os_name_is_unix()
            names = list(entry["target_names"])
            if extractor == "tar":
                extract_tar(archive, extract_dir)
                found = find_file(extract_dir, names, executable_only=executable_only)
            elif extractor == "zip":
                extract_zip(archive, extract_dir)
                names = [name + ".exe" if os.name == "nt" and not name.lower().endswith(".exe") else name for name in names]
                found = find_file(extract_dir, names, executable_only=executable_only)
            elif extractor == "dmg":
                bundle = extract_dmg(archive, destination)
                found = macos_bundle_executable(bundle)
            elif extractor == "appimage":
                extracted = extract_appimage(archive, extract_dir)
                found = find_file(extracted, names, executable_only=True)
                if found is None:
                    apprun = extracted / "AppRun"
                    if apprun.exists():
                        found = apprun
            elif extractor == "msi":
                names = [
                    name + ".exe" if not name.lower().endswith(".exe") else name
                    for name in names
                ]
                found = extract_msi(archive, extract_dir, names)
            elif extractor == "nsis":
                extracted = extract_nsis(archive, extract_dir)
                found = find_file(extracted, ["Obsidian.exe"], executable_only=False)
            else:
                raise RuntimeError("unknown extractor %s" % extractor)
            if found is None:
                raise RuntimeError(
                    "could not locate %s executable after extracting %s"
                    % (entry["name"], archive)
                )
            binary = str(found)
            marker.write_text(binary + "\n", encoding="utf-8")

    if not Path(binary).exists():
        raise RuntimeError("resolved %s binary does not exist: %s" % (app_id, binary))
    record = {
        "name": entry.get("name", app_id),
        "version": version,
        "binary": binary,
        "url": entry.get("url", ""),
        "extractor": entry.get("extractor", ""),
        "archive_sha256": archive_sha,
    }
    return record


def os_name_is_unix():
    return os.name != "nt"


def disable_firefox_default_browser_agent():
    """Remove the installer-registered daily task so it cannot write host home during probing."""
    if os.name != "nt":
        return
    try:
        listing = subprocess.run(
            ["schtasks", "/Query", "/FO", "CSV", "/NH"],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            check=False,
        )
    except OSError:
        return
    for row in csv.reader(listing.stdout.splitlines()):
        if len(row) < 2:
            continue
        task_name = row[0]
        normalized = task_name.lstrip("\\").lower()
        if normalized.startswith("mozilla\\firefox default browser agent "):
            subprocess.run(
                ["schtasks", "/End", "/TN", task_name],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
            subprocess.run(
                ["schtasks", "/Delete", "/TN", task_name, "/F"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )


def export_env(records, manifest, out_dir):
    env_lines = []
    for app_id, record in sorted(records.items()):
        env_lines.append(
            "SEPARATELY_GAUNTLET_%s_BIN=%s"
            % (app_id.upper(), record["binary"].replace("\n", ""))
        )
        env_lines.append(
            "SEPARATELY_GAUNTLET_%s_VERSION=%s"
            % (app_id.upper(), record["version"].replace("\n", ""))
        )
    github_env = os.environ.get("GITHUB_ENV")
    if github_env:
        with open(github_env, "a", encoding="utf-8") as handle:
            handle.write("\n".join(env_lines) + "\n")
    out_dir.mkdir(parents=True, exist_ok=True)
    versions_path = out_dir / ("versions-%s.json" % manifest["os"])
    versions_path.write_text(
        json.dumps(
            {
                "schema": 1,
                "os": manifest["os"],
                "arch": manifest["arch"],
                "apps": records,
            },
            indent=2,
            sort_keys=True,
        )
        + "\n",
        encoding="utf-8",
    )
    for line in env_lines:
        print(line)


def main():
    parser = argparse.ArgumentParser()
    subparsers = parser.add_subparsers(dest="command", required=True)
    resolve = subparsers.add_parser("resolve")
    resolve.add_argument("--manifest", required=True)
    resolve.add_argument("--out-dir", default="")
    install = subparsers.add_parser("install")
    install.add_argument("--manifest", required=True)
    install.add_argument("--cache-dir", required=True)
    install.add_argument("--install-dir", required=True)
    install.add_argument("--out-dir", required=True)
    args = parser.parse_args()

    if args.command == "resolve":
        manifest = resolve_manifest()
        manifest_path = Path(args.manifest)
        manifest_path.parent.mkdir(parents=True, exist_ok=True)
        manifest_path.write_text(
            json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8"
        )
        github_output = os.environ.get("GITHUB_OUTPUT")
        if github_output:
            with open(github_output, "a", encoding="utf-8") as handle:
                handle.write("cache_key=%s\n" % manifest["cache_key"])
        print("Gauntlet manifest (%s/%s):" % (manifest["os"], manifest["arch"]))
        for app_id, entry in sorted(manifest["apps"].items()):
            print("  %s %s (%s)" % (entry["version"], entry["name"], app_id))
        return 0

    manifest = json.loads(Path(args.manifest).read_text(encoding="utf-8"))
    if manifest["os"] != host_os():
        raise RuntimeError(
            "manifest OS %s does not match host %s" % (manifest["os"], host_os())
        )
    cache_dir = Path(args.cache_dir).resolve()
    install_dir = Path(args.install_dir).resolve()
    out_dir = Path(args.out_dir).resolve()
    records = {}
    for app_id, entry in sorted(manifest["apps"].items()):
        record = install_app(app_id, entry, cache_dir, install_dir, out_dir)
        records[app_id] = record
        print(
            "installed %s %s -> %s"
            % (record["name"], record["version"], record["binary"])
        )
    if manifest["os"] == "windows":
        disable_firefox_default_browser_agent()
    export_env(records, manifest, out_dir)
    return 0


if __name__ == "__main__":
    sys.exit(main())
