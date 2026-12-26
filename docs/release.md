# Releases

How a version becomes installers, and how an installed app gets the next one.
Everything is built on the system it is for; the scripts are in
`tools/package/`. None of them publishes anything: the uploads are commands
you run yourself.

## What there is

| System | File | Updates itself |
|---|---|---|
| macOS 13+ | `.dmg` for people, `.zip` for the updater | yes |
| Linux | `.AppImage`, `.tar.gz` | yes, when the user may write there |
| Linux | `.deb`, `.rpm`, `.pkg.tar.zst` | no, it says that there is a new version |
| Windows 10+ | `-setup.exe` (for one user, no administrator) | yes |
| Windows 10+ | `.zip` to unpack anywhere | no, it says that there is a new version |

All are called `Wave-<version>-<system>-<arch>` plus the ending in the
table, with `arm64` or `x64`. The app finds its update by that name, so the
names live twice: in `tools/package/common.py` and in
`crates/wave-app/src/package.rs`.

## Once: the key for updates

An update is installed only when it carries a signature by our key, on every
system. It was made on 2026-12-24 with
[minisign](https://jedisct1.github.io/minisign/) 2 (`brew install minisign`):

```sh
minisign -G -W -p tools/package/update.pub -s waveterm.key
```

The secret half has no password of its own (`-W`) and is only in 1Password, as
the document "waveterm-next update signing key (minisign)". `update.pub` is
compiled into the app. A build without that file
works, but only tells about new versions. The key cannot be changed later without a
release signed with the old one in between.

## Each release

1. **Version.** Change `version` under `[workspace.package]` in `Cargo.toml`, run
   `cargo check` so that `Cargo.lock` follows, and commit. This is the only place:
   the window, `waveterm --version`, `wavesrv`, `wsh`, the bundle, the installers and the
   updater take it from there. `1.2.0-beta.1` is a prerelease of the
   channel `beta`; only who has that version or sets `autoupdate:channel` to
   `beta` gets it.
2. **Checks.** `just ci` on each system.
3. **Packages.** `just package` on each system, see below. It builds the Go part
   first, and stops when a `wsh` is missing or of another version. They land in
   `target/package/`. Compare their sizes with the last release: a file that was
   cut short looks like any other.
4. **Signatures.** Bring the files of all systems into one directory and run
   `just sign-packages <directory>` with `WAVETERM_UPDATE_SECRET_KEY` naming the
   secret key's file; without a directory it takes `target/package/`. It writes a
   `.minisig` beside each package and checks it against `update.pub`. The signed
   comment is the file's name, so an old package cannot be passed off as a new
   version: do not rename files after this.
5. **Publish**, once you mean it. The tag has to be `v` and the version, and the
   packages and their signatures have to be in the same release:

   ```sh
   gh release create v1.2.0 --repo petronijus/waveterm --title "Wave 1.2.0" --notes-file notes.md --draft
   gh release upload v1.2.0 --repo petronijus/waveterm <directory>/Wave-1.2.0-*
   gh release edit v1.2.0 --repo petronijus/waveterm --draft=false
   ```

   Add `--prerelease` to the first command for a version with a channel. Apps look
   for updates when they start and every hour. One whose package is not there yet does not see
   the release, so systems may follow one after another.

## From 0.14 to 1.0

An installed 0.14 finds updates in its own way: it takes only versions of its channel, `pj`, and
reads `pj-mac.yml`, `pj.yml` (Windows) or `pj-linux.yml` from the release. So there was
one release for it, `1.0.0-pj.36`, and `just sign-packages` writes these files beside
the packages of any version with that channel (`tools/package/electron.py`). Upload them
with the rest. From `1.0.1` on versions are plain, and everybody gets them. Whoever
still has 0.14 goes through `1.0.0-pj.36`, so that release has to stay.

What the old updater does with a package, and what ours have for it:

- **macOS**: it accepts a bundle with the same identifier, signed by the same team. When the
  program inside has another name than before, it calls the whole app after it, so there the
  program is `Wave` and not `waveterm`.
- **Windows**: it runs the installer with `--updated`, which then asks nothing, removes the old app
  with its own uninstaller and leaves data and settings alone.
- **AppImage**: it starts the new file once with `APPIMAGE_EXIT_AFTER_INSTALL` and waits for
  its end; `AppRun` ends at once.
- **deb, rpm, pacman**: `/usr/bin/waveterm` belonged to no package. `tools/package/linux/command.sh`
  puts the new link there after the old package has taken its own away.

## macOS

```sh
just package                 # for this Mac's processor
just package --arch x64      # for the other; needs its target in rustup
```

Without an identity the app is signed ad hoc, which runs on the Mac that built
it and nowhere else. The environment names what is used, nothing is taken by
itself:

| Variable | Meaning |
|---|---|
| `WAVETERM_SIGN_IDENTITY` | the certificate, "Developer ID Application: …" as in `security find-identity -v -p codesigning` |
| `NOTARY_PROFILE` | a profile stored with `xcrun notarytool store-credentials` |
| `NOTARY_KEY`, `NOTARY_KEY_ID`, `NOTARY_ISSUER` | or: an App Store Connect key |
| `APPLE_ID`, `APPLE_APP_SPECIFIC_PASSWORD`, `APPLE_TEAM_ID` | or: an Apple ID, as Wave's builds use it; the password is visible in the list of processes while it uploads |

With an identity and one of the three it also goes through Apple's notary, and
the ticket is stapled to the app and the disk image. An installed app accepts an
update only from the same team, so the identity cannot change between two
releases.

## Linux

Build on the oldest system that shall run it, as the packages ask for the glibc
of the build. For releases that is Debian 12, in the container that
`tools/package/linux/Dockerfile` describes; its first lines have the two commands. Elsewhere,
besides the toolchain it needs `mksquashfs` (`squashfs-tools`);
nfpm and the start of the AppImage are fetched once, with fixed checksums.

```sh
just package                               # all five
just package --format deb --format rpm     # some
```

The dependencies are read from the program. A library that `tools/package/linux.py`
does not know stops the packaging, until its packages are written there.
The AppImage uses the system's WebKitGTK and says so when there is none.

## Windows

Needs [NSIS](https://nsis.sourceforge.io) 3 (`winget install NSIS.NSIS`) besides the
toolchain. `just package` in Git Bash makes the installer and the zip.
`WINDOWS_SIGN_CERT_SHA1` names a certificate by its fingerprint; without it
SmartScreen warns whoever downloads the installer. The installer fetches
Microsoft's WebView2 when it is missing (Windows 11 has it).

It understands `/S` (no windows), `/WAITFOR=<process>`, `/RELAUNCH` and
`/D=<directory>`; the first three are how the app runs it.

## Symbols

A report of a crash has places in the program, and symbols turn them into
functions, files and lines. They are taken out of every package into
`target/package/symbols/` (`.dSYM`, `.debug`, `.pdb`) and packed as
`Wave-<version>-<system>-<arch>-symbols.zip`, which goes into the release with the
rest: they fit only the build they came from, and nobody can make them again.
`docs/debugging.md` says how a report is read with them.

## How the app updates

`crates/wave-app/src/updater.rs` asks GitHub for the releases, by the settings
`autoupdate:enabled`, `autoupdate:intervalms` and `autoupdate:channel`, fetches the
package in the background, checks the signature (on macOS the code signature
too) and unpacks it beside the installed app or into the data directory. When
the app quits (`autoupdate:installonquit`), or restarts from the button in the tab
bar, the new one takes the place of the old one; if that fails the old one stays.
On Windows the installer does it, after the app has ended.

`just test-ui update` proves this with a server of its own, a key made for the
occasion and a packaged debug build. `WAVETERM_UPDATES` names another
address for the list of releases, in every build; it does not get around the
signature.

## When something goes wrong

`docs/debugging.md` tells about crashes and slowness. Besides, the app writes
`waveapp.log` in its data directory (`docs/development.md` says where), with what
`wavesrv` says and the backtrace of a crash. At ten megabytes it moves to `logs/`,
where the last five stay. `RUST_LOG=waveterm=debug` says more.
