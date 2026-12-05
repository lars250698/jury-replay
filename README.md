<p align="center">
  <img src="packaging/icons/icon-128.png" width="96" alt="">
</p>

# Jury Replay

Instant replay for the jury at powerlifting meets. Jury Replay records up to
four camera feeds from vMix (or any other NDI® source), from cameras
connected to the computer (webcams, HDMI/SDI capture devices) or from network
streams (SRT, RTSP, RTMP) and lets the jury look
back at a lift: pause, jump back, play in slow motion, step frame by frame and
enlarge one camera, with every angle always showing the same moment.
Recording never stops while the jury watches.

It's made for juries, not video operators: five large buttons, a timeline,
and the mouse wheel to scrub. Everything else stays out of the way in the
settings.

![The jury screen: four cameras live, the timeline and the buttons](manual/images/live.jpg)

<table>
  <tr>
    <td><img src="manual/images/replay.jpg" alt="Replay, paused behind live"></td>
    <td><img src="manual/images/enlarged.jpg" alt="One camera enlarged"></td>
    <td><img src="manual/images/settings.jpg" alt="The settings next to the jury screen"></td>
  </tr>
  <tr>
    <td align="center">Replay: paused, 33 s behind live</td>
    <td align="center">One camera enlarged</td>
    <td align="center">Settings beside the jury screen</td>
  </tr>
</table>

## Features

- Up to four cameras in a 2×2 grid, over NDI, connected to the computer
  (AVFoundation on macOS, Media Foundation on Windows) or as SRT, RTSP or
  RTMP streams (FFmpeg); click one to enlarge it. IP cameras are found on
  the network (ONVIF), and phones or encoders can send SRT straight to the
  app.
- **Live**, **Back 5 s**, **Forward 5 s**, **Play/Pause** and **Slow motion** as big buttons,
  each with a keyboard key; frame steps, a clickable timeline and the mouse
  wheel as a jog wheel.
- All cameras stay in sync, also in slow motion and while scrubbing; a
  per-camera offset lines up cameras with different delays.
- The recording lives in memory only (a ring buffer of the most recent
  footage, one minute by default); nothing is written to disk.
- Built to run unattended for a whole meet: keeps the screen awake,
  reconnects lost cameras by itself and restarts after a crash.
- English and German.
- Updates itself from GitHub Releases, only when the operator says so.

## Download

Installers for macOS (Apple Silicon, macOS 13 or later) and Windows (64-bit)
are on the [Releases](../../releases) page. NDI comes with the app; nothing
else needs to be installed.

The manual explains everything from installing to troubleshooting:
[English](manual/en.md) · [Deutsch](manual/de.md).

## Building from source

You need Rust (stable, edition 2024) and the
[NDI 6 SDK](https://ndi.video/for-developers/ndi-sdk/), plus:

- **macOS:** Homebrew's `jpeg-turbo`, `pkgconf` and `ffmpeg`
  ```bash
  brew install jpeg-turbo pkgconf ffmpeg
  ```
  Homebrew's FFmpeg has no SRT; for SRT build the installers' FFmpeg
  (needs `cmake`) and link it:
  ```bash
  packaging/build-ffmpeg.sh
  ```
  ```bash
  PKG_CONFIG_PATH=$PWD/target/ffmpeg/lib/pkgconfig cargo run --release -p app --features bundled-ffmpeg -- --windowed
  ```
- **Windows:** Rust with the MSVC toolchain, CMake and NASM on the `PATH`,
  and FFmpeg from vcpkg (`packaging/vcpkg-ffmpeg.ps1`); build with
  `--features bundled-ffmpeg`.

Then run the app in a window:

```bash
cargo run --release -p app -- --windowed
```

No cameras at hand? Use generated test cameras:

```bash
cargo run --release -p app -- --windowed --synthetic
```

or send four test feeds over NDI from a second terminal:

```bash
cargo run --release -p ndi-testsrc
```

and pick them in the settings like real cameras, or start the app with
`--ndi-auto "JR Test"`.

`--help` lists all options. Checks, as CI runs them:

```bash
cargo clippy --workspace --all-targets --release -- -D warnings
```

```bash
cargo test --workspace --release
```

The UI tests drive the whole app without a window: they click and press
keys like the jury does, go through every settings tab, quit, pretend an
update, receive SRT streams (both ways round) and an NDI sender started by
the tests themselves, and compare screenshots with the references in
`crates/app/tests/snapshots` (one per OS). They need the FFmpeg that ships
(SRT; see `packaging/README.md`, "FFmpeg"). On macOS:

```bash
packaging/build-ffmpeg.sh
PKG_CONFIG_PATH=$PWD/target/ffmpeg/lib/pkgconfig cargo test -p app --release --features e2e,bundled-ffmpeg e2e
```

On Windows it's the same `cargo test` with vcpkg's FFmpeg. Without NDI
installed the NDI test skips itself. After an intended change of the
screen, run them with `UPDATE_SNAPSHOTS=1` and check the new references
before committing. CI runs them every night and on pull requests with the
label `e2e` (see `packaging/README.md`). It also installs every installer
it builds on a fresh computer and checks the app starts, finds NDI and
records (`packaging/test-installed.sh`, `.ps1`), tests a whole update
from one build to another every night (`packaging/test-update.sh`,
`.ps1`), and once a week runs an hour-long soak test (`jr-soak`).

## How it's built

| Crate | What it does |
|---|---|
| `app` | The program: jury screen, settings, packaging (egui with wgpu) |
| `ndi` | Minimal NDI 6 bindings; loads the NDI library at run time |
| `capture` | Cameras connected to the computer: AVFoundation (macOS), Media Foundation (Windows) |
| `stream` | Network streams (RTSP, SRT caller and listener, RTMP) through FFmpeg, decoded to UYVY |
| `onvif` | Finds IP cameras on the network (WS-Discovery) and asks them for their RTSP address |
| `recorder` | Ingest: NDI receivers, capture devices and streams → JPEG encoder threads → ring buffers |
| `buffer` | Ring buffer of encoded frames with time- and size-based eviction |
| `codec` | JPEG encoding and decoding (libjpeg-turbo) |
| `playback` | Shared playhead, decode workers with cache, live path |
| `testsrc` | Synthetic camera scenes for tests and the test sender |
| `ndi-testsrc` | Sends synthetic camera feeds as NDI sources |
| `bench` | Encode/decode throughput benchmark |

Installers, releases, signing and updates: [packaging/README.md](packaging/README.md).

## Licence

Jury Replay is under the [MIT licence](LICENSE): use, change and pass it on
as you like.

That covers this repository's code, not NDI. The installers include the NDI
runtime under the terms of the NDI SDK licence; see the
[licence agreement](packaging/licence-agreement.txt). Building from source
needs the NDI SDK, which comes with its own licence; if you distribute your
own build, its terms apply to you. The licences of the other libraries
inside the app go into the installers as third-party notices
(`packaging/third-party-notices.sh`). The NDI declarations in
`crates/ndi/src/sys.rs` are taken from the NDI SDK headers, which Vizrt NDI AB
publishes under the MIT licence (notice in that file).
NDI® is a registered trademark of Vizrt NDI AB. More about NDI at
[ndi.video](https://ndi.video).
