# Packaging

Installers for the people at the meet. The NDI runtime is **not** bundled
(its licence wants it installed separately); the app explains on screen when
it is missing.

## Automatic (GitHub Actions)

Every push runs clippy and the tests on macOS and Windows. A push to `main`
(or *Run workflow* on the Actions tab) also builds both installers; download
them from the run's **Artifacts**:

- `jury-replay-macOS`: `Jury-Replay-<version>-macos-arm64.dmg`
- `jury-replay-Windows`: `Jury Replay_<version>_x64-setup.exe`

## By hand

Once: `cargo install cargo-packager --locked`.

**macOS** (needs Homebrew's `jpeg-turbo` and `pkgconf`):

```bash
packaging/package-macos.sh
```

Writes `target/packages/Jury Replay.app` and the `.dmg`.

**Windows** (needs Rust with MSVC, CMake and NASM on the `PATH`):

```powershell
cargo packager --release -p app -f nsis
```

Writes `target\packages\Jury Replay_<version>_x64-setup.exe`. The installer
installs for the current user (no administrator rights), in English or
German, with a Start-menu entry and an uninstaller. cargo-packager downloads
NSIS by itself.

## Signing

Without certificates the packages work but warn on first open:

- macOS: "unidentified developer" → right-click the app → **Open** once.
- Windows: SmartScreen "Windows protected your PC" → **More info** →
  **Run anyway** once.

To sign:

- **macOS:** with an Apple Developer ID, run
  `MACOS_SIGNING_IDENTITY="Developer ID Application: Name (TEAMID)" packaging/package-macos.sh`,
  then notarize the `.dmg` with `xcrun notarytool submit … --wait` and
  `xcrun stapler staple`.
- **Windows:** with a code-signing certificate, sign the `.exe` with
  `signtool sign /fd sha256 /tr <timestamp-url> /td sha256 …`, or set
  cargo-packager's `windows.signing-command`.

## How it's put together

- `crates/app/Cargo.toml`, `[package.metadata.packager]`: name, bundle id,
  icons, formats, installer options.
- `.cargo/config.toml`: libjpeg-turbo is linked **statically** (from
  Homebrew on macOS, built from source on Windows), so the app needs nothing
  besides the NDI runtime.
- `packaging/make-icons.swift`: draws the icon. After changing it run
  `swift packaging/make-icons.swift` (on a Mac) and commit the results in
  `packaging/icons/` and `crates/app/assets/icon-64.rgba`.
- The app watches itself: the process you start keeps a second one (the app)
  running and starts it again after a crash. `--no-watchdog` switches that
  off for debugging.
