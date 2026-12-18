# drmvnc design

What the code cannot say by itself: why drmvnc is built the way it is, what must stay true, and where it stops. The
README says what it does for a user; AGENTS.md says how to work in the repo.

## Purpose and scope

drmvnc is a VNC server for the physical screen. It runs as a root service from boot, below every desktop session, reads
what the kernel scans out to the monitor through DRM/KMS, and injects input through `uinput` as if a keyboard and mouse
were plugged in. A viewer sees and drives the login screen, the lock screen, a desktop or a text console alike, under
any compositor or none.

The alternative was the desktops' own VNC servers. GNOME's and Plasma's run inside a user's session and see only it;
GNOME Shell also refuses screen sharing on the login and lock screens. Nothing in them shows the physical screen
whatever session is on it, so drmvnc exists to do that. RDP stays with the desktops (the notes repo's
`research/remote-desktop.md` has the findings and the decision).

In scope: one monitor at a time, the standard VNC encodings, password authentication, keyboard and mouse, the hardware
cursor, noVNC in a browser, x86_64 and aarch64 Linux. Not in scope: anything that needs to run inside a session
(clipboard), and the TightVNC-only extras listed under Limits.

## Invariants

- One thread does everything. The main loop captures a frame between `rfbProcessEvents` calls, and LibVNCServer's input
  callbacks run inside that call. So framebuffer writes and input never race, and no locking exists. Anything that adds
  a thread has to give that up on purpose.
- The framebuffer handed to LibVNCServer is 32-bit BGRX, which is what every capture path writes. A capture converts to
  it; it never asks the server to convert.
- Capture runs only while at least one viewer is connected. With none, the loop only serves the network, every 200 ms.
  The first viewer's connection also taps Shift, because a blanked screen shows nothing to capture.
- A viewer is never dropped because capture failed. When capture stops (screen off, new size or mode), the last frame
  stays, the screen is woken, and capture is set up again until something is on screen; a new size reaches viewers that
  can resize.
- The dirty-tile bitmap (64-pixel tiles) is the only record of what changed. Whoever writes the frame sets bits in it;
  `frame_written` turns the bits into the rectangles LibVNCServer is told to send.
- Everything is compiled in from pinned sources except glibc, libgcc, libdrm and the graphics driver's EGL and GLES. The
  driver libraries cannot be bundled, since they must match the GPU and the kernel. CI's `ldd` check fails the release
  on any other shared library.
- The release binary contains LibVNCServer (GPL-2.0-or-later), so it is distributed under the GPL with its `COPYING`
  beside it. drmvnc's own code stays MIT.

## Flows

### Startup

1. Read the password file if given (a warning, not an error, when it is longer than the 8 characters VNC uses; an error
   when empty). Without one, anyone who can reach the port gets the screen, and a warning says so.
2. Create the virtual keyboard and pointer. Either may be missing without `uinput`; drmvnc then serves a screen with no
   input and says so.
3. Wait for something to capture, waking the screen every 2 seconds. A machine that boots to a blank screen still ends
   up serving.
4. Write noVNC out for `--web`, create the LibVNCServer screen at the captured size, listen.

### Choosing a capture

`setup_capture` tries, in order:

1. libdrmtap. It detiles and decompresses AMD, Intel and NVIDIA scanouts through EGL and reduces 10-bit and HDR formats
   to 8 bits, so what comes out is linear. It also reads the cursor plane and the CRTC's refresh rate.
2. A direct map of a linear framebuffer through PRIME or a dumb buffer. This works only for linear buffers, as in VMs,
   and is refused for any other modifier. It has no cursor and no refresh rate.
3. fbdev, only on a machine with no DRM card at all. On a machine with one, the fbdev is the text console's buffer,
   which a desktop never draws into, so it would show a stale console.

`--monitor` skips the fallbacks, because only libdrmtap can pick an output; the fallbacks would show a different one.
`--device` naming a `/dev/fb*` goes to fbdev directly.

### Recovering libdrmtap

libdrmtap can fail early in boot, before the display stack has set a mode, while the direct map already works. A capture
that came from the direct map, or from fbdev found by searching, carries `retry_tap`; one asked for by name with
`--device /dev/fb*` does not. While viewers are connected the loop tries libdrmtap when the first viewer connects and
every two seconds after. When it succeeds, the capture is replaced and the screen is resized on the same VNC connection,
so viewers stay connected and get the cursor and the correct frame rate.

### The loop

One pass: maybe try libdrmtap again; capture into the server's framebuffer; mark the tiles that changed; read and crop
the cursor; then serve the network for the rest of the frame time (`--fps`, or the monitor's refresh rate up to 60, or
30 when unknown). A capture error starts the "set it up again" path above. A replacement capture swaps the framebuffer,
resets the dirty bitmap and the cursor tracker, and recomputes the frame time.

### Input

A viewer's pointer position is scaled into the uinput device's fixed 0..32767 range from the current screen size, so the
device is never recreated when the screen changes size. Wheel steps arrive as a press and a release of a button bit and
count once, on the press. The keyboard device declares every key code up to 255: a code the device did not declare is
dropped by the kernel, which is how the arrows, Home/End and the right-hand modifiers were once lost. Keysyms map to
Linux key codes by US key positions; a keysym with no mapping is logged and ignored.

### The cursor

The hardware cursor is a plane of its own, so it is not in the captured frame. drmvnc reads its image and position from
libdrmtap and sends viewers a cursor shape and position; LibVNCServer draws it into the frame for viewers that cannot
draw cursors.

- Planes are 64 to 256 pixels square and mostly transparent, so the image is cropped to its visible pixels. The hotspot
  moves the opposite way, so the click point stays put.
- A shape must fit in LibVNCServer's 32 KB update buffer whole (pixels, the 1-bit mask, headers). A larger one stalled
  the connection, so it is not sent and viewers draw their own.
- amdgpu, i915 and nvidia report no hotspot. Where a viewer just moved the pointer, the hotspot is estimated as the
  pointer minus the image's corner. A pointer event within 300 ms of the read counts as the viewer's, not the machine's,
  and the cursor position is not echoed back then.
- A shape is identified by a hash of its size and pixels; the shape is re-sent only when it or its hotspot changes.

### Browser access

`--web` serves noVNC from LibVNCServer's own HTTP server, which needs files on disk. noVNC comes from LibVNCServer's
`webclients` (a submodule inside the submodule), is embedded in the binary, and is written to
`$XDG_CACHE_HOME/drmvnc-web` (the temporary directory without it) at each start, replacing what an older version left.
The start page, `contrib/web/index.vnc`, relies on LibVNCServer substituting `$PORT` in `.vnc` files, and takes the VNC
port from `?port=` when given, because behind a port forward the VNC port is not the server's own. LibVNCServer takes
websocket and plain VNC connections on one port, so noVNC connects to the VNC port.

## Decisions

- **LibVNCServer, not kmsvnc's own RFB code.** drmvnc began as a fork of kmsvnc with its own RFB, tokio and DES. Serving
  through LibVNCServer 0.9.15 gives ZRLE, Tight, Hextile, Zlib, desktop resizing and shared clients, as GNOME's and
  Plasma's VNC servers have, with far less code to keep correct. The own RFB code, tokio and DES were removed with it.
- **Statically compiled dependencies.** LibVNCServer, zlib and libjpeg-turbo build from pinned sources in
  `crates/libvncserver-sys`, so the binary needs no VNC or compression library on the host. A new dependency is compiled
  in, not linked from the host.
- **libjpeg-turbo with SIMD required.** Tight needs JPEG for photographic areas; the first 1920x1080 frame went out at
  54 KB against 1.5 MB raw. `REQUIRE_SIMD` fails the build rather than quietly producing a slow one, which is why nasm
  is a build requirement.
- **No TLS or crypto library.** Password authentication uses LibVNCServer's own DES. TLS (VeNCrypt) would need OpenSSL
  or GnuTLS compiled in, and macOS Screen Sharing would not use it; see Limits.
- **The password comes from a file, never the command line.**
- **Sharing modes are TightVNC's settings.** The five modes are TightVNC's `AlwaysShared`, `NeverShared` and
  `DisconnectClients`, pinned by a test. The default has moved twice, with reasons: `takeover` first, to behave like
  RDP; then `shared`, because a viewer that reconnects by itself when dropped (macOS Screen Sharing) took the screen
  straight back from the one that kicked it; then `client`, which lets each viewer's own request decide, as TightVNC's
  defaults do. `client-refuse` is the same but refuses, instead of disconnecting, a viewer that asks for the screen to
  itself.
- **Options can come from `DRMVNC_<OPTION>`**, so a systemd drop-in changes one without editing the shipped unit.
- **Reading the screen, not a session.** Reading the scanout needs `CAP_SYS_ADMIN` and so root, and `/dev/uinput` needs
  root too. The unit hardens the rest: no new privileges, a read-only system, closed device policy that allows only DRM,
  `uinput` and fbdev nodes, and a cache directory for the driver's shader cache, which has no room anywhere else under
  the read-only system.
- **Release baseline on Ubuntu 24.04.** Release binaries target the latest stable Debian and Rocky Linux (13 and 10
  today), and build on Ubuntu 24.04, whose glibc 2.39 is no newer than either. General validation uses `ubuntu-latest`.
  Raise the baseline only after checking both targets' glibc and host library requirements; keep a pinned build image
  where a newer runner would exceed either. The runner's compiler may stay current. The driver's EGL/GLES still come
  from the system, so glibc is not the only requirement.
- **A prerelease publishes from an `rc-` branch and a release from main**, decided in CI by whether the version has a
  pre-release part.
- **NixOS gets a flake that builds from source.** The release binaries are built for other distros. The flake's runpath
  includes `/run/opengl-driver/lib`, where NixOS puts the graphics driver. The module sets up the same hardened unit.
- **Cheap capture.** kmsvnc's history, which drmvnc keeps, moved capture to on demand, then to a single pass that
  compares tiles while copying, and added a cache of mapped buffers, to cut CPU on a Pi 4. The cache is keyed by GEM
  handle, because one framebuffer handle can be recycled over rotating buffers, which once served a stale frame. The
  uncached GPU mapping is read sequentially, row by row, left to right, since that is the only fast way to read it.

## Limits

These are in the README's "Not yet supported", with the reasons repeated here because they shape what can be added.

- Clipboard needs a helper inside the session on the monitor that follows it from session to session. GNOME gives
  background programs only Mutter's private remote desktop interface for the clipboard; KWin has a data-control protocol
  of its own.
- One monitor is shown at a time. Placing monitors side by side is easy; mapping the pointer needs the desktop's logical
  layout and scaling, which only the compositor knows.
- Keyboard layouts: viewers send characters, which drmvnc places by US key positions. drmvnc sits below the sessions, so
  it cannot tell which layout the one on the monitor uses. The QEMU extended-key-event extension would avoid the
  question, but LibVNCServer's server side does not support it.
- No encryption, for the VNC port and for `--web`'s HTTP alike. Use a trusted LAN, a VPN or an ssh tunnel.
- Cursors larger than about 80x80 pixels after cropping are not sent.
- A window the compositor scans out on an overlay plane (fullscreen video or games, more often on KWin) is missing from
  the frame; libdrmtap composes planes only through its lower-level packet API.
- Not planned, since only TightVNC's own viewer uses them: file transfer (as root it would open every file to any
  viewer), a separate view-only password, asking the person at the desk to accept a viewer. VNC has no H.264; for
  GPU-encoded video, use RDP.
- macOS Screen Sharing negotiates RFB 3.3 and zlib with any non-Apple server, so it is slower than viewers that use
  Tight with JPEG.

## Direction

The README's unsupported list is the backlog; no order among its items is recorded anywhere. TLS, a layout-aware
keyboard and a multi-monitor view are each blocked on something outside the repo (a compiled-in crypto library, the QEMU
key extension in LibVNCServer, the compositor's layout).
