# Packaging

Installers for the people at the meet. They carry the NDI library, so
nothing else has to be installed (see *NDI inside the installers*).

## Automatic (GitHub Actions)

Every pull request (each push to it), every push to `main` and every version
tag runs clippy and the tests on macOS and Windows. A branch without a pull
request isn't checked; *Run workflow* on the Actions tab checks it. A push to `main`
(or *Run workflow* on the Actions tab) also builds both installers; download
them from the run's **Artifacts**:

- `jury-replay-macOS`: `Jury-Replay-<version>-macos-arm64.dmg`
- `jury-replay-Windows`: `Jury-Replay-<version>-windows-x64-setup.exe`

The macOS package job also runs the stream tests against the FFmpeg that
goes into the app (the checks use Homebrew's). All builds use `--locked`,
so a `Cargo.lock` that doesn't match `Cargo.toml` fails the run. Dependabot
proposes updates for the actions and the Rust dependencies once a month.

Then **Installed app** installs each installer on a fresh runner, without
the NDI SDK or a Rust build: a wrong argument must end it with exit code 2,
it must start with a test camera, load NDI from its own folder, accept
itself as an installed copy (so updates work) and record without errors;
on Windows it is then uninstalled and nothing may be left. The scripts work
by hand too:

```bash
packaging/test-installed.sh target/packages/Jury-Replay-<version>-macos-arm64.dmg
```

```powershell
packaging\test-installed.ps1 target\packages\Jury-Replay-<version>-windows-x64-setup.exe
```

The Windows one replaces and removes an installed Jury Replay of the same
user, and both open the app's window for a moment.

For a version tag, a separate job signs the Mac app with the Developer ID
and the update files (see *Signing* and *Updates*), once the installed
apps passed. The installers are built without any signing key.

The **soak test** (workflow *Soak*) records two 720p test cameras for an
hour on macOS and Windows every Sunday, or as long as you choose with *Run
workflow*, without the UI: `jr-soak` (`crates/playback/src/bin`) does what
a jury does after each lift once a minute and checks that memory levels
off, nothing restarted, the buffer holds its window and every action
showed the right frames. On the shared runners it doesn't judge speed;
for that, run it on the venue computer with its real cameras:

```bash
cargo run --release -p playback --bin jr-soak -- --ndi-auto --hours 8 --csv soak.csv
```

`--help` lists its options (test cameras, sizes, NDI sources).

The **UI tests** (`crates/app/src/e2e/`, workflow *E2E*) drive the whole
app on macOS and Windows: the jury screen, every settings tab, the PIN,
quitting, updates, and real sources started on the runner (SRT both ways
round with a short clip from `crates/app/tests/fixtures`, and an NDI
sender; the workflow installs the NDI SDK and the FFmpeg that ships). They
compare screenshots with the references in `crates/app/tests/snapshots`. They run every night on
`main` (skipped when `main` hasn't changed since the last nightly run that
passed), on a pull request when you add the label **`e2e`** (add it again
after new pushes), and with *Run workflow* on any branch. A failed
screenshot comparison leaves the new screenshot and the difference in the
run's **Artifacts**, together with the screens the tests saw. After an
intended change of the screen, *Run workflow* with **Write new reference
screenshots** ticked: the runners' new references are in the artifacts
`e2e-references-macOS` and `-Windows`; check them, put them into
`crates/app/tests/snapshots` and commit them.

## Making a release

1. On GitHub → **Actions** → **Deploy** → **Run workflow**, keep the
   branch `main`, enter the new version and press **Run workflow**. It must
   be one step up from the version in `Cargo.toml`: from 0.4.1, that's
   0.4.2 (patch), 0.5.0 (minor) or 1.0.0 (major). The workflow checks that
   (`packaging/bump-version.sh`), sets it in `Cargo.toml` and `Cargo.lock`,
   builds once, commits "chore(release): v0.5.0" to `main`, tags it
   `v0.5.0` and pushes both.
2. The tag starts CI: it checks that the tag matches the version, runs
   clippy and the tests, builds both installers with the latest NDI 6 SDK
   and creates a **draft release** "Jury Replay v0.5.0" with the DMG and
   the Windows installer attached and notes listing the commits since the
   last release.
3. On GitHub → **Releases**, open the draft, adjust the notes if you like,
   and press **Publish release**. From then on installed copies offer it as
   an update (see *Updates*).

A tag that doesn't match the version stops the run before anything is
built. Without the workflow, do step 1 by hand: run
`packaging/bump-version.sh 0.5.0`, commit, then `git tag v0.5.0` and
`git push origin main v0.5.0`.

### Setting up the Deploy workflow (once)

The workflow pushes with a **deploy key**, not with its own token: a push
made with the workflow's token starts no other workflow, so the tag
wouldn't start the release, and a protected `main` only lets the push
through for someone on its bypass list.

1. Make a key pair without a passphrase:
   ```bash
   ssh-keygen -t ed25519 -N "" -C "jury-replay deploy" -f deploy-key
   ```
2. Repository → **Settings** → **Deploy keys** → **Add deploy key**: paste
   `deploy-key.pub`, tick **Allow write access**.
3. **Settings** → **Environments** → **New environment** `deploy`. Under
   *Deployment branches and tags* choose *Selected branches and tags* and
   add `main`; under *Environment secrets* add `DEPLOY_KEY` with the
   contents of `deploy-key` (the private key). Optionally add yourself as a
   *Required reviewer*, so each release waits for your approval.
4. Delete both key files.

**When `main` gets protected**, use a ruleset (Settings → **Rules** →
**Rulesets**), not the classic branch protection: only rulesets can let a
deploy key bypass them. In the ruleset for `main` (e.g. *Require a pull
request before merging*, *Require status checks to pass* with the two
*Check* jobs), add **Deploy keys** under *Bypass list*. That covers all of
the ruleset's rules, signed commits included (the release commit isn't
signed). If you also protect the `v*` tags with a ruleset, give it the same
bypass.

## By hand

Once: `cargo install cargo-packager --locked --version 0.11.8` and
`cargo install cargo-about --locked --version 0.9.3 --features cli` (for the
third-party notices). CI uses the same versions; change them in
`.github/workflows/ci.yml` too.

Both need the NDI 6 SDK installed
(https://ndi.video/for-developers/ndi-sdk/): its library goes into the
installer.

**macOS** (needs Homebrew's `jpeg-turbo`, `pkgconf` and `cmake`):

```bash
packaging/package-macos.sh
```

Writes `target/packages/Jury Replay.app` (with the NDI library in
`Contents/Frameworks`) and the `.dmg`. The first run also builds FFmpeg
into `target/ffmpeg` (see *FFmpeg* below).

**Windows** (needs Rust with MSVC, CMake and NASM on the `PATH`):

```powershell
packaging\vcpkg-ffmpeg.ps1
packaging\stage-ndi.ps1
bash packaging/third-party-notices.sh
cargo packager --release -p app -f nsis
```

`stage-ndi.ps1` copies the NDI library from the SDK into `target\ndi\`;
without it the installer would be built without NDI.
`third-party-notices.sh` writes the third-party notices into
`target\notices\` (see below); run it with Git's bash (`bash` in
PowerShell can be WSL's). `package-macos.sh` runs it by itself.

Writes `target\packages\Jury Replay_<version>_x64-setup.exe`. The installer
installs for the current user (no administrator rights), in English or
German, with a Start-menu entry and an uninstaller. cargo-packager downloads
NSIS by itself.

## Updates

Installed copies look for a newer version at start-up and offer it in the
settings (blue dot on the gear); the operator installs it with a button,
never automatically, because the restart loses the recorded footage. How
it works (`crates/app/src/update.rs`):

- The app reads `latest.json` from the newest **published** release
  (`…/releases/latest/download/latest.json`). Drafts are invisible, so
  pressing *Publish release* is what sends an update out. The repository
  must be public for this.
- `latest.json` names the update file per system and its signature. The app
  installs only files signed with the private key that belongs to
  `packaging/update-key.pub`.
- macOS: the update is `Jury-Replay-<version>-macos-arm64.app.tar.gz` (the
  finished app); it replaces the app in place and starts again.
- Windows: the update is the setup `.exe`; it runs with a progress bar
  only, closes the app and starts the new version.
- The package jobs build the update files without the key. For a version
  tag, the **Sign** job downloads them, has the Mac app signed with the
  Developer ID first (see *Signing*), and signs them with
  `cargo packager signer sign`; only that one step has the key in its
  environment, and nothing in it compiles code or runs an installer. The release job then writes `latest.json` and attaches
  everything. (`package-macos.sh` still signs by itself when
  `UPDATE_SIGNING_KEY` is set, for building by hand.)

While `packaging/update-key.pub` is empty, updates are off: the app says
"not available in this copy" and CI only warns.

**Setting it up (once):**

1. Make a key pair (it asks for a password; you may leave it empty):
   ```bash
   cargo packager signer generate --path ~/jury-replay-update.key
   ```
2. Copy the contents of `~/jury-replay-update.key.pub` into
   `packaging/update-key.pub` and commit it.
3. On GitHub → Settings → Environments, make the environment
   `release-signing` (the `sign` job in `ci.yml` uses it; the Developer
   ID's secrets go there too, see *Signing*) and add its
   secrets `UPDATE_SIGNING_KEY` (the contents of `~/jury-replay-update.key`)
   and, if you set one, `UPDATE_SIGNING_KEY_PASSWORD`. Only that job can
   read them. Recommended: make yourself a required reviewer there, so
   every release waits for your approval before anything is signed.
4. Keep the private key somewhere safe (password manager). Lost, installed
   copies can't be updated any more and need a manual reinstall with a new
   key.

The first release that contains the key has to be installed by hand once;
from then on copies update themselves.

**Testing without GitHub:** serve a `latest.json` and the files locally and
start an installed copy with
`JURY_REPLAY_UPDATE_URL=http://127.0.0.1:8000/latest.json`. Development
builds (`cargo run`) never update themselves: only an installed copy may
replace itself.

`packaging/test-update.sh` (macOS) and `packaging\test-update.ps1`
(Windows) do all of that by themselves: they build an old copy (claiming
version 0.0.1) and the current version as its update, sign the update with
a throwaway key, serve it, and check that the installed old copy installs
it and starts again as the new version. Those two builds trust the
throwaway key and install without the button: they are made with
`JURY_REPLAY_TEST_UPDATE_KEY` set (and `JURY_REPLAY_TEST_VERSION` for the
old one), which releases never are; the app logs a warning when it is such
a build. CI runs them in the E2E workflow (job *Update*). The Windows one
replaces and removes an installed Jury Replay, and the new version there
starts with the usual settings folder, since the installer starts it
without arguments.

## NDI inside the installers

The NDI SDK licence allows shipping the NDI library with the app, and NDI's
documentation asks apps to keep their own copy in the app folder rather
than rely on one installed on the computer. In return:

- **Licence agreement:** `packaging/licence-agreement.txt` carries the
  terms NDI requires (section 3 d of the SDK licence agreement). The Windows
  installer shows it before installing; the DMG contains it.
- **Notice and link:** "NDI® is a registered trademark of Vizrt NDI AB" and
  a link to ndi.video, on the Inputs tab (where sources are chosen) and in
  the manuals.
- **Third-party licences:** NDI's licence file goes with the library
  (`libndi_licenses.txt` in `Contents/Resources` on macOS, where a signed
  app keeps its non-code files; `Processing.NDI.Lib.Licenses.txt` next to
  the library on Windows).
- **Up to date:** releases must carry the latest NDI version. CI downloads
  the current NDI 6 SDK on every packaging run, so that's automatic; when
  packaging by hand, update the SDK first.
- **Never commit** the NDI library or other SDK files to this repository:
  the licence only allows passing them on inside the app.

The app looks for its own copy first (next to the exe on Windows,
`Contents/Frameworks` on macOS), then for an NDI installed on the computer
(which is what `cargo run` uses during development).

## FFmpeg (network streams)

SRT, RTSP and RTMP streams are received and decoded with FFmpeg, linked
**statically** into the program, so the installers carry no extra libraries
and the app can't start without them. Built are FFmpeg's libavformat,
libavcodec, libavutil and libswscale with all of FFmpeg's own decoders,
demuxers, parsers and protocols, the same on both platforms, so whatever a
camera or encoder sends plays on either; plus SRT and a TLS library. No
encoders or muxers (the app only receives) and no GPL parts. The app is
open source, which together with the notices (below) is what the LGPL asks
for static linking.

- **macOS:** `packaging/build-ffmpeg.sh` downloads FFmpeg, SRT and mbedTLS
  (versions and SHA-256 checksums in the script), builds them into
  `target/ffmpeg` and skips that when the build is already there. mbedTLS
  makes FFmpeg LGPL version 3. CI caches the result per script version.
  `package-macos.sh` runs it and checks that the app links no FFmpeg from
  the computer.
- **Windows:** `packaging/vcpkg-ffmpeg.ps1` builds FFmpeg and SRT (with
  OpenSSL) with vcpkg as static libraries, release builds only (the
  triplet `x64-windows-static-md-release` in `packaging/vcpkg/triplets`), in
  the versions that `packaging/vcpkg/vcpkg.json` pins: its registry
  `baseline` is a commit of microsoft/vcpkg, which vcpkg fetches and takes
  the ports and versions from. The runner's own vcpkg only provides the
  program, so an older vcpkg on the runner image doesn't matter. CI caches
  the finished libraries (`.github/actions/windows-ffmpeg`), keyed on
  `packaging/vcpkg`, the script and the compiler's version (major.minor):
  only the first run after one of those changes builds; later ones restore
  in about a minute.
- The feature `bundled-ffmpeg` (crates/app) links this static FFmpeg; the
  installers are built with it. Without it the app links the FFmpeg that
  pkg-config finds as a library, which is fine for development (Homebrew's
  `ffmpeg`; it has no SRT).
- Rust copies the static libraries into the build of `ffmpeg-sys-next` and
  doesn't notice when they change. `build-ffmpeg.sh` therefore cleans that
  crate after building, and CI's Rust cache key includes the FFmpeg build.
  After rebuilding FFmpeg any other way: `cargo clean -p ffmpeg-sys-next`
  (and with `--release`).

To update FFmpeg, SRT or mbedTLS on macOS, change the version and checksum
in `build-ffmpeg.sh`; on Windows, set the `baseline` in
`packaging/vcpkg/vcpkg.json` to a newer microsoft/vcpkg commit. Update the versions
in `packaging/licences/ffmpeg.txt` too. `ffmpeg-next` in `crates/stream`
must support that FFmpeg version.

## Signing

Unsigned, the packages work but warn on first open:

- macOS (app signed ad hoc): "Apple could not verify …" → System Settings
  → Privacy & Security → **Open Anyway** once (before macOS 15:
  right-click the app → **Open**).
- Windows: SmartScreen "Windows protected your PC" → **More info** →
  **Run anyway** once.

### macOS: Developer ID and notarization

With a Developer ID, the release's **Sign** job signs the app and its
DMG and has Apple notarize both (`packaging/sign-macos.sh`). Apple's
ticket is stapled to the app and the DMG, so macOS opens them without a
warning even offline, as at a venue; it only asks once whether to open an
app downloaded from the internet. The job then installs the signed DMG
and runs `test-installed.sh` on it with `REQUIRE_NOTARIZED=1`, which also
asks Gatekeeper. Only after that it signs the update files, so the update
is the notarized app.

The signature also keeps macOS's permissions (camera, local network)
across updates: they belong to the developer's signature, where with the
ad-hoc signature each new version counted as a new app.

The app is signed with the hardened runtime, which only loads libraries
signed by the same team. The bundled `libndi.dylib` is signed along with
it; an NDI runtime installed elsewhere on the computer can't be loaded
by a Developer ID build (the bundled one is always found first).

**Setting it up (once):**

1. In the Apple Developer account (Certificates, Identifiers & Profiles →
   Certificates → +), make a **Developer ID Application** certificate. Only
   the account holder can. Make the request from Keychain Access on this
   Mac (Certificate Assistant → Request a Certificate From a Certificate
   Authority, saved to disk), download the certificate and open it, so it
   lands in the login keychain with its private key.
2. Check that it's there: `security find-identity -v -p codesigning`
   lists "Developer ID Application: Name (TEAMID)".
3. Export it with its private key from Keychain Access (My Certificates →
   right-click → Export, as `.p12` with a password), then turn it into
   text for GitHub: `base64 -i jury-replay-developer-id.p12 | pbcopy`.
4. In App Store Connect → Users and Access → Integrations → App Store
   Connect API, make a **team key** with the *Developer* role. Download
   the `.p8` file (only possible once) and note its Key ID and the Issuer
   ID shown above the list.
5. In the GitHub environment `release-signing` (see *Updates*), add the
   secrets:
   - `MACOS_CERTIFICATE`: the base64 text from step 3;
   - `MACOS_CERTIFICATE_PASSWORD`: its export password;
   - `APPLE_API_KEY`: the contents of the `.p8` file;
   - `APPLE_API_KEY_ID` and `APPLE_API_ISSUER`.
6. Keep the `.p12`, its password and the `.p8` in a password manager, then
   delete the files.

Without `MACOS_CERTIFICATE` the job only warns and the Mac app stays signed
ad hoc.

By hand, with the certificate in the keychain:

```bash
xcrun notarytool store-credentials jury-replay --key AuthKey_XXXX.p8 --key-id XXXX --issuer <issuer-id>
```

```bash
MACOS_SIGNING_IDENTITY="Developer ID Application: Name (TEAMID)" NOTARY_PROFILE=jury-replay packaging/package-macos.sh
```

`SKIP_NOTARIZE=1` instead of `NOTARY_PROFILE` only signs, to try the
signed app on this Mac (other Macs refuse it). The certificate runs out
after five years: renew it and replace the two certificate secrets.
Copies already installed keep working.

### Windows

With a code-signing certificate, sign the `.exe` with
`signtool sign /fd sha256 /tr <timestamp-url> /td sha256 …`, or set
cargo-packager's `windows.signing-command`.

## Third-party notices

The app contains other people's code: libjpeg-turbo, FFmpeg with SRT
and mbedTLS/OpenSSL, and some 300 Rust libraries. Their licences ask for their copyright notices to go along with
the program, so both installers carry `THIRD-PARTY-NOTICES.txt` (next to
the exe on Windows, in `Contents/Resources` on macOS).

`packaging/third-party-notices.sh` writes it on every packaging run, so it
follows the dependencies by itself:

- the Rust libraries come from cargo-about: `about.toml` lists the accepted
  licences (a dependency under any other licence stops the build until it's
  checked and added) and `packaging/third-party-notices.hbs` is the layout;
- libjpeg-turbo is C, so cargo-about doesn't see it: its licence is in
  `packaging/licences/libjpeg-turbo.txt`. Check it when Homebrew's or
  turbojpeg-sys's libjpeg-turbo gets a new major version.
- FFmpeg, SRT and the TLS libraries likewise: `packaging/licences/ffmpeg.txt`
  says what is inside and where the sources are, followed by the licence
  texts in `packaging/licences/` (LGPLv3 with the GPLv3 it refers to,
  MPL 2.0, Apache 2.0).

NDI isn't in there: its own licence file ships next to the library, and the
licence agreement covers it (see above).

## How it's put together

- `crates/app/Cargo.toml`, `[package.metadata.packager]`: name, bundle id,
  icons, formats, installer options.
- `packaging/Info.plist`: merged into the app's Info.plist; holds the texts
  macOS shows when it asks for camera access (`NSCameraUsageDescription`;
  without it macOS ends the app the moment it touches a camera) and for
  local network access (`NSLocalNetworkUsageDescription`: finding IP
  cameras, receiving streams).
- `packaging/entitlements.plist`: the camera entitlement
  (`com.apple.security.device.camera`), passed to `codesign` by
  `package-macos.sh`. With the hardened runtime (Developer ID builds) the
  app can't use a camera without it.
- `.cargo/config.toml`: libjpeg-turbo is linked **statically** (from
  Homebrew on macOS, built from source on Windows), so the app needs nothing
  besides the NDI runtime.
- `packaging/make-icons.swift`: draws the icon. After changing it run
  `swift packaging/make-icons.swift` (on a Mac) and commit the results in
  `packaging/icons/` and `crates/app/assets/icon-64.rgba`.
- `crates/app/build.rs`: on Windows, puts `jury-replay.ico`, the name,
  company and copyright into `jury-replay.exe`, so Explorer, the Start menu,
  the taskbar and the installed-apps list show the icon (and virus scanners
  see a complete version resource). Needs the Windows SDK's resource
  compiler, which comes with the MSVC build tools.
- The app watches itself: the process you start keeps a second one (the app)
  running and starts it again after a crash. Ending it on purpose (Task
  Manager, Ctrl+C, Force Quit) doesn't restart it; on Windows only crash
  exit codes do (a panic, or 0xC0000000 and above). `--no-watchdog`
  switches that off for debugging.
