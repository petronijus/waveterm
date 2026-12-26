"""macOS: the application bundle, its signature, and the files for people (dmg)
and for the updater (zip)."""

from __future__ import annotations

import datetime
import os
import plistlib
import shutil
import subprocess
from pathlib import Path

import symbols
from binary import made_for
from common import HERE, ICONS, ID, NAME, Package, Problem, answer, fresh, run, say

# What Wave 0.14 and WKWebView need.
OLDEST_SYSTEM = "13.0"
ENTITLEMENTS = HERE / "macos" / "entitlements.plist"
# Never by default: a signature speaks for a person.
IDENTITY = "WAVETERM_SIGN_IDENTITY"
AD_HOC = "-"

# Programs in the terminals ask for these in the app's name.
USES = {
    "NSAppleEventsUsageDescription": "use AppleScript",
    "NSAudioCaptureUsageDescription": "record the sound of this computer",
    "NSBluetoothAlwaysUsageDescription": "use Bluetooth",
    "NSCalendarsUsageDescription": "use Calendar data",
    "NSCalendarsFullAccessUsageDescription": "use Calendar data",
    "NSCameraUsageDescription": "use the camera",
    "NSContactsUsageDescription": "use your contacts",
    "NSLocalNetworkUsageDescription": "reach other devices in your network",
    "NSLocationAlwaysUsageDescription": "use your location information, even in the background",
    "NSLocationUsageDescription": "use your location information",
    "NSLocationWhenInUseUsageDescription": "use your location information while active",
    "NSMicrophoneUsageDescription": "use your microphone",
    "NSPhotoLibraryUsageDescription": "use your photos",
    "NSRemindersUsageDescription": "use your reminders",
    "NSRemindersFullAccessUsageDescription": "use your reminders",
}


def resources(bundle: Path) -> Path:
    return bundle / "Contents" / "Resources"


def info(package: Package) -> dict:
    return {
        "CFBundleIdentifier": ID,
        "CFBundleName": NAME,
        "CFBundleDisplayName": NAME,
        "CFBundleExecutable": package.program,
        "CFBundleIconFile": "icon.icns",
        "CFBundlePackageType": "APPL",
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundleDevelopmentRegion": "en",
        "CFBundleShortVersionString": package.version,
        "CFBundleVersion": package.version,
        "LSMinimumSystemVersion": OLDEST_SYSTEM,
        "LSApplicationCategoryType": "public.app-category.developer-tools",
        "NSPrincipalClass": "NSApplication",
        "NSHighResolutionCapable": True,
        "NSSupportsAutomaticGraphicsSwitching": True,
        "NSHumanReadableCopyright": f"\u00a9 {datetime.date.today().year} petronijus. With Wave's server, "
        "\u00a9 Command Line Inc.",
        # A browser pane shows any page, and those of this computer have no TLS.
        "NSAppTransportSecurity": {"NSAllowsArbitraryLoads": True, "NSAllowsLocalNetworking": True},
        # crates/wave-app/src/open.rs gives each of them a pane. "Alternate":
        # the app offers itself and never becomes the default by itself.
        "CFBundleURLTypes": [
            {
                "CFBundleURLName": "Web page",
                "CFBundleTypeRole": "Viewer",
                "CFBundleURLSchemes": ["http", "https"],
                "LSHandlerRank": "Alternate",
            }
        ],
        "CFBundleDocumentTypes": [
            {
                "CFBundleTypeName": "Folder",
                "CFBundleTypeRole": "Viewer",
                "LSItemContentTypes": ["public.folder"],
                "LSHandlerRank": "Alternate",
            },
            {
                "CFBundleTypeName": "Document",
                "CFBundleTypeRole": "Viewer",
                "LSItemContentTypes": ["public.text", "public.image", "com.adobe.pdf"],
                "LSHandlerRank": "Alternate",
            },
        ],
    } | {key: f"A program running in {NAME} wants to {use}." for key, use in USES.items()}


def bundle(package: Package, program: Path, collect) -> Path:
    """The whole application, signed. `collect` fills its resources."""
    app = fresh(package.out / f"macos-{package.arch}") / f"{NAME}.app"
    (app / "Contents" / "MacOS").mkdir(parents=True)
    packed = app / "Contents" / "MacOS" / package.program
    shutil.copy2(program, packed)
    symbols.split(program, packed, package)
    collect(resources(app), "app")
    shutil.copy2(ICONS / "icon.icns", resources(app))
    with (app / "Contents" / "Info.plist").open("wb") as file:
        plistlib.dump(info(package), file)
    sign(app)
    check(app, package)
    return app


def identity() -> str:
    return os.environ.get(IDENTITY) or AD_HOC


def sign(app: Path) -> None:
    """From the inside out, as every signature covers what is under it."""
    name = identity()
    command = ["codesign", "--force", "--sign", name, "--options", "runtime"]
    command.append("--timestamp=none" if name == AD_HOC else "--timestamp")
    parts = [path for path in resources(app).rglob("*") if path.is_file() and not path.is_symlink()]
    for part in (part for part in parts if (made_for(part) or [""])[0] == "macos"):
        run(*command, part, stderr=subprocess.PIPE)
    run(*command, "--entitlements", ENTITLEMENTS, app, stderr=subprocess.PIPE)


def check(app: Path, package: Package) -> None:
    run("plutil", "-lint", "-s", app / "Contents" / "Info.plist")
    run("codesign", "--verify", "--deep", "--strict", app)


def notary() -> list[str] | None:
    """The credentials for Apple's notary, when the environment has some."""
    ways = [
        {"NOTARY_PROFILE": "--keychain-profile"},
        {"NOTARY_KEY": "--key", "NOTARY_KEY_ID": "--key-id", "NOTARY_ISSUER": "--issuer"},
        {"APPLE_ID": "--apple-id", "APPLE_APP_SPECIFIC_PASSWORD": "--password", "APPLE_TEAM_ID": "--team-id"},
    ]
    for way in ways:
        if not os.environ.get(next(iter(way))):
            continue
        missing = [name for name in way if not os.environ.get(name)]
        if missing:
            raise Problem(f"for Apple's notary {', '.join(missing)} is missing in the environment")
        return [part for name, option in way.items() for part in (option, os.environ[name])]
    return None


def notarize(file: Path, credentials: list[str]) -> None:
    say(f"waiting for Apple's notary: {file.name}")
    command = ["xcrun", "notarytool", "submit", str(file), "--wait", "--timeout", "1h", *credentials]
    # Not through run(): a failure would print the command with the password.
    done = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding="utf-8")
    if done.returncode or "status: Accepted" not in done.stdout:
        raise Problem(f"Apple's notary did not accept {file.name}:\n{done.stdout}")


def archive(app: Path, file: Path) -> None:
    file.unlink(missing_ok=True)
    run("ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", app, file)


def pack(package: Package, app: Path) -> list[Path]:
    update, image = package.file(".zip"), package.file(".dmg")
    credentials = notary() if identity() != AD_HOC else None
    archive(app, update)
    if credentials:
        notarize(update, credentials)
        run("xcrun", "stapler", "staple", app)
        # Again, with the ticket inside.
        archive(app, update)
    elif identity() != AD_HOC:
        say("not notarized: the environment has no credentials (docs/release.md)")

    contents = fresh(package.out / f"macos-{package.arch}-dmg")
    run("ditto", app, contents / app.name)
    (contents / "Applications").symlink_to("/Applications")
    image.unlink(missing_ok=True)
    run("hdiutil", "create", "-quiet", "-volname", NAME, "-srcfolder", contents, "-format", "ULFO", image)
    shutil.rmtree(contents)
    run("hdiutil", "verify", "-quiet", image)
    if identity() != AD_HOC:
        run("codesign", "--force", "--sign", identity(), "--timestamp", image, stderr=subprocess.PIPE)
    if credentials:
        notarize(image, credentials)
        run("xcrun", "stapler", "staple", image)
        say(answer("spctl", "--assess", "--verbose=2", "--type", "execute", app, stderr=subprocess.STDOUT))
    return [image, update]
