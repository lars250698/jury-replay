# Jury Replay — User manual

*Deutsche Fassung: [de.md](de.md)*

Jury Replay records up to four camera feeds, from vMix (over NDI®), from
cameras connected to the computer or from network streams (SRT, RTSP,
RTMP), and lets
the jury look back at a lift: pause, jump back, slow motion, step frame by
frame, enlarge one camera. Recording never stops while the jury watches.

This manual has two parts:

- **[For the jury](#for-the-jury)**: watching a lift again. One page.
- **[For the operator](#for-the-operator)**: setting the program up before the meet.

---

## For the jury

### The screen

![The jury screen: four cameras live, the timeline and the buttons](images/live.jpg)

- **Top:** the cameras, all four in a 2×2 grid, or one enlarged. They take
  up as much of the screen as possible. An enlarged camera grows out of its
  place in the grid (and shrinks back into it), so you always see which one
  it is. Pointing at a camera with the mouse says what a click does.
- **Below the cameras, left:** **LIVE** (red) when you see the cameras as
  they are now. **REPLAY −0:07** (amber) when you look back; the time says
  how far behind live you are. Next to it: *Paused*, *Playing* or *Playing
  in slow motion*. In replay an amber frame also runs round the cameras.
  On the right of this row is the small gear for the settings.
- **Below that:** the timeline, across the whole width. The right end is
  *now*, the left end is the oldest footage that is kept (by default one
  minute).
- **Bottom:** five large buttons. The small label under each one is its key.

### The five buttons

| Button | Key | What it does |
|---|---|---|
| **Live** | Enter | Back to the live picture. |
| **Back 5 s** | ← or J | Pauses and jumps 5 seconds back. Press again to go further back. |
| **Forward 5 s** | → | Pauses and jumps 5 seconds forward. A jump that reaches the present goes back to live (with the standard settings). Greyed out while live (nothing is ahead). |
| **Pause / Play** | Space | Pauses, or plays on from where you are. |
| **Slow motion 0.5×** | S | Switches slow motion on or off. Pressed while live, it plays on in slow motion from the moment on screen. Stays on until you switch it off. |

Every camera always shows the same moment, also in slow motion and while
scrubbing.

While playback runs at the oldest footage (the left end of the timeline),
**Back**, **Pause** and **Slow motion** are greyed out and do nothing:
going further back, stopping or slowing down there would only let the
picture drop out of the recording. **Live** and **Forward** still work.
A paused picture keeps all its buttons until its footage drops out; then
it plays on (or goes back to live), and the buttons change at that moment.

![Replay, paused 33 seconds behind live: amber label and frame](images/replay.jpg)

### Looking at a lift again — the usual way

1. Press **Back** (once or twice) to get to the start of the lift.
2. Press **Slow motion** if you want, then **Play**.
3. Click a camera to see it large (or press 1–4). Click it again or press
   Esc to see all cameras.
4. Press **Live** when you're done.

When playback catches up with the present, it goes back to **Live** by
itself. The same happens if a picture stays paused so long that its
footage drops out of the recording (after about a minute with the standard
settings).

![One camera enlarged in replay](images/enlarged.jpg)

### More controls

| What | How |
|---|---|
| Jump to any moment | Click or drag on the timeline. |
| One frame back / forward | , (comma) and . (period). Pauses first. With one camera enlarged, the steps follow that camera's frames. |
| Jog through the footage | Turn the mouse wheel (or scroll on the trackpad) anywhere in the window: up goes back, down goes forward, one notch per frame. Turning back from Live pauses there. Works while the window is in front. |
| Enlarge camera 1–4 | Click the camera, or keys 1, 2, 3, 4. |
| All cameras again | Click the enlarged camera, or 0 or Esc. |

### What the cameras may show

| Message | Meaning |
|---|---|
| **No signal** | That camera isn't sending right now (the last picture stays visible). The other cameras carry on. It reconnects by itself. |
| **No recording at this time** | That camera wasn't recording at the moment you're looking at. |
| **Waiting for picture** | The camera has just started. |

### Settings and quitting

- The small **gear** (bottom right, above the end of the timeline) opens the
  settings. It is for the operator and may ask for a PIN.
- Closing the window asks **"Quit Jury Replay?"** first, because quitting
  loses the recorded footage. **Keep running** is the safe answer.

---

## For the operator

### Installing

Download the installer for your system from the project's **Releases**
page on GitHub (github.com/lars250698/jury-replay/releases) and install it.
NDI comes with Jury Replay; nothing else needs to be installed.

- **macOS:** open the `.dmg` and drag *Jury Replay* to *Applications*.
  The first time, right-click it → **Open** → **Open** (macOS asks once
  because the app isn't from the App Store). The `.dmg` also holds the
  licence agreement.
- **Windows:** run `Jury-Replay-…-windows-x64-setup.exe`. If Windows says
  "Windows protected your PC", click **More info** → **Run anyway** (once).
  The installer shows the licence agreement, then installs for the current
  user and adds a Start-menu entry.

### Updating

When Jury Replay starts with an internet connection, it looks for a newer
version. If there is one, a small **blue dot** appears on the gear, and the
settings say *"Jury Replay … is available"* at the top.

1. Click **Install update…**, then **Install and restart**.
2. Jury Replay downloads the update, installs it and starts again (on
   Windows a short progress window appears). The settings are kept.

Installing restarts the program, so **the recorded footage is lost**:
update at home or before the meet, never during it. Nothing is installed
without the button. Without internet (normal at a venue) nothing happens;
the program works as before. **Check now** under *Diagnostics* looks again.

### Starting

Start Jury Replay on the computer that shows the jury screen. It opens in
full screen. On the very first start the settings open by themselves:
choose the cameras, then press **Done**.

The display stays on and the computer doesn't sleep while Jury Replay runs.

If Jury Replay ever ends because of an internal error, it starts again by
itself within a few seconds. If the screen freezes and stays frozen for
more than a minute, it is restarted the same way. The footage recorded
before is lost; the settings show a note and the log has the details.

### Opening the settings

Click the **gear** at the bottom right of the jury screen (above the end of
the timeline). If a PIN is set,
enter it and press **Open** (or Enter). A wrong PIN just means a short
pause before you can try again.

The settings panel opens on the right; the jury screen on the left can still
be used with the mouse. Keys and the jog wheel do nothing while the settings
are open, and replay doesn't go back to live by itself, so close them when
you're done. Changes are saved when you press
**Done**.

![The settings panel on the right, the jury screen still usable on the left](images/settings.jpg)

### Inputs

At the top: how many NDI sources and IP cameras are on the network, how
many cameras are connected to this computer, and NDI's trademark notice
with a link to ndi.video.

One block per camera slot (1–4):

- **Enabled:** whether the slot is used.
- **Source:** a camera connected to this computer (webcam or capture
  device, listed under *Cameras on this computer*), an NDI source from the
  network (under *NDI sources*), an IP camera found on the network (under
  *IP cameras (ONVIF)*), *Network stream (RTSP, SRT, RTMP)*, *SRT sender
  (phone, encoder) sends to this computer*, *Test camera (generated)* for
  trying things without vMix, or *None*. The lists update by themselves.
  A source that is saved but missing right now is marked
  *(not on the network)* or *(not connected)*; Jury Replay connects as soon
  as it is back. A camera on this computer can feed only one slot.
- **Address** (only for *Network stream*): where Jury Replay fetches the
  stream. It always connects by itself; the other side waits for it:
  - **SRT from vMix:** in vMix, set the output's SRT type to **Listener**
    with a port (e.g. 9000). Enter `srt://` with the vMix computer's name
    or IP address and that port: `srt://vmix-pc:9000`.
  - **RTSP** (IP cameras): the camera's stream address, e.g.
    `rtsp://192.168.1.20/stream1`. With a password:
    `rtsp://user:password@192.168.1.20/stream1`. The log hides the
    password, but the settings file stores the address as plain text, like
    the settings PIN: use a camera login made for this, not an important
    one.
  - **RTMP:** the address on the RTMP server that vMix or the camera
    streams to, e.g. `rtmp://server/live/front`.

  Stream pictures arrive a little later than over NDI (about a quarter
  second for SRT, more for RTMP). If such a camera is behind the others,
  raise the *Sync offset* on the others.
- **IP cameras (ONVIF):** most IP and PTZ cameras announce themselves on
  the network and appear in the list by themselves. After choosing one,
  enter its **User name** and **Password** (the login of the camera's web
  page) and press **Connect**. Jury Replay asks the camera for its video
  stream (1080p if it has it) and fills in the address; from then on the
  slot is a *Network stream*. A camera that isn't listed (some can't be
  found this way): enter its RTSP address as a *Network stream* instead.
- **SRT sender sends to this computer:** for phones and encoders that send
  to an address (e.g. the free app *Larix Broadcaster*, OBS, many encoders
  and action cameras). Jury Replay waits on the slot's **Port** (9001 for
  slot 1, 9002 for slot 2 …); the settings show the addresses to enter in
  the sender, e.g. `srt://192.168.1.10:9001`. Each slot needs its own
  port. The phone and this computer must be on the same network.
- **Network access:** the first time Jury Replay looks for IP cameras or
  waits for a sender, the system may ask whether it may use the network.
  Answer **Allow** (macOS: *Allow* for the local network; Windows: allow
  it for *private networks*, which may need an administrator). On Windows,
  if the question is closed or cancelled, Windows blocks Jury Replay: a
  slot then keeps waiting for its sender and no IP cameras are found. Allow
  it afterwards in *Windows Security → Firewall & network protection →
  Allow an app through firewall* (tick **Jury Replay** for *Private*).
- **Camera access:** the first time a camera on this computer is used,
  the system may ask whether Jury Replay may use the camera. Answer
  **Allow** (on macOS: **OK**). If access was refused, the slot's line says
  so and where to allow it (macOS: *System Settings → Privacy & Security →
  Camera*; Windows: *Settings → Privacy & security → Camera*, "Let desktop
  apps access your camera").
- **Label:** the name shown on the camera (for example "Front", "Side left").
- **Sync offset:** shows this camera later by the given time (0–5000 ms),
  live and in replay, so all cameras show the same moment. Only needed if
  one camera is visibly ahead of the others. Takes effect at once, without
  restarting recording.
- The green line below says what the slot is recording right now.

Changes to sources (and to the buffer, below) take effect when you apply
them. **Applying restarts
recording and clears the buffer** — so do it before the session, not
during a lift. While such changes are waiting, a bar at the bottom of the
panel offers **Apply now** or **Undo these changes**; on **Done** it asks
again.

### Buffer

- **Buffer length:** how far back the jury can go (10 to 600 s, default
  60 s).
- **JPEG quality:** picture quality of the recording (50–95). 85 is the
  tested default; higher uses more memory.
- **Memory estimate:** how much RAM the buffer will take, per camera and in
  total, compared with the memory of this computer. Each camera's buffer is
  limited to what the computer can spare. Red means that limit is reached:
  the buffer will hold less than the length you set. Choose a shorter buffer
  or a lower quality.

Changes here also restart recording when applied.

### Controls

- **Jump back / forward:** how many seconds **Back** and **Forward** go
  (1–30 s, default 5 s).
- **Slow motion speed:** 0.25×, 0.5× or 0.75×.
- **At the live edge:** return to live when playback catches up (on by
  default).
- **At the oldest footage:** return to live when a picture stays paused (or
  in slow motion) so long that it drops out of the buffer (on by default).
  When it's off, playback goes on at normal speed from the oldest footage
  that is left.
- **When idle:** return to live after a time without any input (off by
  default).
- **Keys:** click a key to remove it; click **Add key** and press the new
  key to add one. A key can only do one thing; if it was used elsewhere,
  the panel says what changed. **Reset all keys to defaults** restores the
  table in the jury section above. The mouse and the on-screen buttons
  always work.

These take effect at once, without restarting recording.

### Display

- **Language:** *Automatic* (follows the system language: German on a
  German system, otherwise English), *English* or *Deutsch*. Applies at
  once.
- **Full screen:** applies at once.
- **Monitor:** which screen to open on at the next start (0 = wherever the
  window opens; 1, 2 … in the system's order).
- **Settings PIN:** leave empty for none. It keeps curious hands out of the
  settings; it is not a security feature.

### Diagnostics

For checking and troubleshooting: NDI version, memory and CPU use, screen
rate, where the settings file and the log file are, and per camera the
frame rate, dropped frames, buffer fill, signal losses and restarts.
*Thinned* counts frames left out on purpose because the camera sends
faster than the app records (60 frames per second); that is not a fault.
**Show the log folder** opens the folder with the log files. *Updates*
shows whether a newer version is available (see *Updating*).

### When something goes wrong

| Problem | What to do |
|---|---|
| A camera shows **No signal** | Check that vMix is sending that output over NDI and the network cable. Jury Replay reconnects by itself when the signal comes back. |
| A source is *(not on the network)* | Same as above. The name must match what vMix sends. |
| A camera on this computer is *(not connected)* or shows **No signal (camera not connected)** | Check its USB or HDMI cable and that it's switched on. Jury Replay starts it again by itself once it's back. |
| **No signal (no access to the camera …)** | The system doesn't let Jury Replay use the camera. Allow it where the message says, then restart Jury Replay. |
| **No signal (camera in use by another program)** | Close the other program (video calls, camera app, OBS …). Jury Replay tries again every second. |
| **No signal (server not reachable)** or **(no answer from the server)** | Check the stream address, the network cable, and that the other side is sending. For SRT: vMix's SRT output must be set to *Listener* on that port. Jury Replay tries again every 2 seconds. |
| **No signal (can't connect …)** | Jury Replay can't tell more than that. Check the computer or server name, the part after it (e.g. `/live/front`), an SRT passphrase if one is set, and that the other side is sending. For SRT from vMix: the output set to *Listener* on that port. |
| **No signal (stream not found on the server)** | The part after the server name (e.g. `/live/front`) doesn't match what is being sent. |
| **No signal (the server wants a user name and password)** | Put them into the address: `rtsp://user:password@camera/stream1`. |
| **No signal (stream ended)** | The sender stopped. Jury Replay connects again when it starts sending. |
| **No signal (waiting for the sender on port …)** | Nothing has called yet. Check the address in the sender (the settings show it) and that the phone or encoder is on the same network and sending. On Windows, allow Jury Replay in the firewall (see *Network access*). |
| **No signal (port … is used by another program)** | Another program, or another slot, waits on that port. Choose a different **Port**. |
| An IP camera isn't in the list | It may not offer ONVIF, or ONVIF is switched off in its web page. Enter its RTSP address as a *Network stream* (the camera's manual has it). On Windows, check that Jury Replay is allowed in the firewall (see *Network access*). |
| **wrong user name or password** after *Connect* | Use the login of the camera's web page. Some cameras need ONVIF users to be created separately in their web page. |
| One camera is a little ahead of the others | Inputs → raise **Sync offset** on that camera until it matches the others. |
| The buffer holds less than its length | Diagnostics says "holds X of Y s". Right after starting it's still filling. Otherwise it grows by itself. |
| The jury screen says **NDI couldn't be loaded** | Part of the installation is missing. Install Jury Replay again (see *Installing*), then start it again. |
| Something else | Diagnostics → **Show the log folder** and send the newest log file. It lists every signal loss, format change and error with the time. |

### Where things are kept

| What | macOS | Windows |
|---|---|---|
| Settings | `~/Library/Application Support/jury-replay/config.toml` | `%APPDATA%\jury-replay\config.toml` |
| Logs (the newest 20 runs) | `…/jury-replay/logs/` | `…\jury-replay\logs\` |

The recording itself lives only in memory; nothing is written to disk.

---

NDI® is a registered trademark of Vizrt NDI AB. Jury Replay includes the
NDI runtime; more about NDI at [ndi.video](https://ndi.video). Jury Replay
is free software under the MIT licence. The licences of the other software
inside it are in `THIRD-PARTY-NOTICES.txt`: next to the program on Windows,
inside the app on macOS (right-click the app → Show Package Contents →
Contents → Resources).
