# drmvnc

A VNC server for the physical screen, below any desktop session. It shows what someone sitting at the monitor sees, at
all times: the login screen, the lock screen, a desktop, or a text console, under GNOME, Plasma, any other compositor,
or none. Keyboard and mouse input go in as if plugged into the machine, so logging in through drmvnc is logging in at
the monitor.

This is how VNC works on Windows, where the server runs as a system service outside every session. On Linux, GNOME's and
Plasma's VNC servers run inside a user's session and see only that session, so they cannot show the login screen or
follow the machine from one session to the next. drmvnc runs as a root service from boot instead, and reads the screen
from the kernel's DRM/KMS output.

## How it works

| Part   | What it uses                                                                                                                                                                                                                                                                                                |
| ------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Screen | [libdrmtap](https://github.com/rustdesk-org/libdrmtap) reads the framebuffer being scanned out to the monitor. Tiled and compressed GPU layouts (AMD, Intel, NVIDIA) are converted through EGL, and 10-bit and HDR formats are reduced to 8 bits. Plain linear framebuffers, as in VMs, are mapped directly |
| VNC    | [LibVNCServer](https://github.com/LibVNC/libvncserver) 0.9.15, the server library GNOME's and Plasma's VNC servers use: Tight with JPEG ([libjpeg-turbo](https://libjpeg-turbo.org) 3.2.1, with its SIMD encoders), ZRLE, Hextile, Zlib, desktop resizing, VNC password authentication                      |
| Input  | A virtual keyboard and an absolute mouse through the kernel's `uinput`                                                                                                                                                                                                                                      |

LibVNCServer, libjpeg-turbo, zlib and libdrmtap are compiled into the binary from pinned sources. The only libraries it
loads from the system are glibc, libdrm and the graphics driver's EGL and GLES, which have to match the GPU and kernel.

The hardware cursor is drawn on a plane of its own, so it is not in the captured frame: drmvnc sends its shape and
position to viewers, which draw it themselves, and LibVNCServer draws it into the frame for viewers that cannot.

When the screen is blank or off, drmvnc taps Shift to wake it. When the screen changes size or mode, clients that can
resize are told.

## Requirements

- Linux with DRM/KMS, kernel 5.7 or newer, and glibc 2.39 or newer (Ubuntu 24.04, Debian 13, Rocky Linux 10, current
  Arch, Fedora, openSUSE Tumbleweed and NixOS)
- the `uinput` kernel module
- root, for reading another process's framebuffer (`CAP_SYS_ADMIN`) and for `/dev/uinput`
- x86_64 or aarch64

Release binaries target the latest stable major releases of Debian and Rocky Linux. They are built on Ubuntu 24.04,
whose glibc 2.39 is no newer than Debian 13's 2.41 or Rocky Linux 10's 2.39. Keep the build environment pinned until
both target distros can run binaries built on its replacement. The graphics driver's EGL/GLES libraries still come from
the system; the glibc baseline alone does not replace those requirements.

## Install

Download the release archive for your architecture from [Releases](https://github.com/meop/drmvnc/releases), or with
[ghpm](https://github.com/meop/ghpm):

```sh
ghpm add drmvnc
```

Then run it as a system service. A root service must not run a binary a user can overwrite, so copy it somewhere root
owns:

```sh
sudo install -m 0755 drmvnc /usr/local/bin/drmvnc
sudo install -d -m 0700 /etc/drmvnc
printf '%s\n' 'secret' | sudo tee /etc/drmvnc/password > /dev/null
sudo chmod 0600 /etc/drmvnc/password
echo uinput | sudo tee /etc/modules-load.d/drmvnc.conf
sudo modprobe uinput
sudo install -m 0644 contrib/drmvnc.service /etc/systemd/system/drmvnc.service
sudo systemctl enable --now drmvnc
```

[`contrib/drmvnc.service`](contrib/drmvnc.service) is the unit.

### NixOS

The release binaries are built for other distros, so on NixOS use the flake, which builds drmvnc from source and has a
module for the service:

```nix
{
  inputs.drmvnc.url = "git+https://github.com/meop/drmvnc?submodules=1";

  outputs = { nixpkgs, drmvnc, ... }: {
    nixosConfigurations.myhost = nixpkgs.lib.nixosSystem {
      modules = [
        drmvnc.nixosModules.default
        {
          services.drmvnc = {
            enable = true;
            passwordFile = "/etc/drmvnc/password";
            openFirewall = true;
          };
        }
      ];
    };
  };
}
```

The module loads `uinput`, enables the graphics stack, and runs the same hardened unit. Its options are `port`,
`passwordFile`, `sharing` and `openFirewall`. The binary finds the graphics driver in `/run/opengl-driver/lib`.

Keep the desktop from blanking the screen, including at the login screen, or every connection starts with the wake
delay.

## Usage

```
drmvnc [--port 5900] [--listen 0.0.0.0] [--password-file FILE] [--sharing client|shared|takeover|single]
       [--web] [--web-port 5800] [--fps N] [--monitor CONNECTOR] [--device /dev/dri/cardN]
```

| Option            | Meaning                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| ----------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `--port`          | VNC port, 5900 by default                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `--listen`        | address to listen on; `0.0.0.0`, the default, is every IPv4 and IPv6 address                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `--password-file` | file whose first line is the VNC password. VNC passwords are 8 characters; longer ones are cut by clients. Without one, anyone who can reach the port gets the screen                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `--sharing`       | Each VNC viewer asks to share the screen or to have it to itself. `client`, the default and TightVNC's: the viewer's request decides, and one asking for the screen to itself disconnects the others. `client-refuse`: the same, but such a viewer is refused while others are connected. `shared`: every viewer shares, whatever it asks (TightVNC's `AlwaysShared`). `takeover`: a new viewer disconnects the others (`NeverShared`); macOS Screen Sharing reconnects by itself when dropped, so it takes the screen straight back. `single`: later viewers are refused while one is connected (`NeverShared` without `DisconnectClients`) |
| `--web`           | serve noVNC, built into drmvnc, so a browser opens the screen at `http://<host>:5800/`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `--web-port`      | HTTP port for `--web`, 5800 by default; noVNC then connects to the VNC port. Behind a port forward, add the forwarded VNC port to the address: `http://<host>:<forwarded web port>/?port=<forwarded VNC port>`                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `--fps`           | most frames per second captured while a viewer is connected: the monitor's refresh rate by default, up to 60, or 30 where it is unknown                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `--monitor`       | the monitor to show, by its connector name (as `HDMI-A-1` or `DP-1`); the first one showing by default                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `--device`        | a DRM card or fbdev device; the first card showing something by default                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |

Every option can also come from the environment, as `DRMVNC_<OPTION>`: `DRMVNC_SHARING=shared`, `DRMVNC_WEB=true`. A
systemd drop-in sets them without changing the unit.

Every option can also come from the environment, as `DRMVNC_<OPTION>`: `DRMVNC_SHARING=shared`, `DRMVNC_WEB=true`. A
systemd drop-in sets them without changing the unit.

drmvnc logs at info level by default: viewers connecting and leaving, and the screen changing. `RUST_LOG=debug` adds
LibVNCServer's own notes and, every 10 seconds while viewers are connected, how long captures take and how much changed.
Add `Environment=RUST_LOG=debug` to the unit to see them in the journal.

If drmvnc starts before libdrmtap can capture the screen, it can serve a fallback frame while the display starts. While
using a fallback, it retries libdrmtap when the first viewer connects and every two seconds while viewers remain
connected. When libdrmtap becomes available, capture switches without disconnecting viewers.

## Not yet supported

What common VNC viewers use and drmvnc lacks:

- **Clipboard.** Copy and paste needs a helper inside the session on the monitor, following it from session to session:
  GNOME offers background programs only Mutter's private remote desktop interface for the clipboard, and KWin a
  data-control protocol of its own.
- **All monitors as one screen.** One monitor is shown at a time (`--monitor` picks it). Placing them side by side is
  easy; mapping the pointer needs the desktop's logical layout and scaling, which only the compositor knows.
- **Keyboard layouts.** Viewers send characters, which drmvnc places by US key positions. drmvnc sits below the
  sessions, so it cannot tell which layout the session on the monitor uses. The QEMU extension, where viewers send
  physical key positions (TigerVNC, noVNC, Remmina), would avoid the question, but LibVNCServer's server side does not
  support it.
- **Encryption.** LibVNCServer can speak TLS (VeNCrypt) with OpenSSL or GnuTLS compiled in; TigerVNC and Remmina would
  use it, macOS Screen Sharing would not.
- **Large cursors.** A cursor shape has to fit LibVNCServer's 32 KB update buffer, about 80x80 pixels once cropped; a
  larger one is not sent, and viewers draw their own.
- **Overlay planes.** A window the compositor scans out on an overlay plane (fullscreen video or games, more often on
  KWin) is missing from the frame; libdrmtap composes planes only through its lower-level packet API.

Not planned, since only TightVNC's own viewer uses them: file transfer (and running as root, it would open every file to
any viewer), a separate view-only password, asking the person at the desk to accept a viewer. VNC has no H.264; for
GPU-encoded video, use RDP.

macOS Screen Sharing negotiates the oldest protocol version (3.3) and zlib with any non-Apple server, so it is slower
than viewers that use Tight with JPEG, like TigerVNC, RealVNC or noVNC through `--web`.

## Security

VNC is not encrypted, even with a password, and neither is `--web`'s HTTP: use it on a trusted LAN or through a VPN or
ssh tunnel. drmvnc can see and control the login screen and every session shown on the monitor.

## Building

```sh
git clone --recurse-submodules https://github.com/meop/drmvnc
cd drmvnc
cargo build --release
```

Building needs cmake, nasm (for libjpeg-turbo's SIMD), clang (for bindgen), a C compiler, and the headers of libdrm, EGL
and GLES. LibVNCServer comes from the `crates/libvncserver-sys/libvncserver` submodule, pinned to its 0.9.15 release.

## Credits and licenses

drmvnc started as a fork of [kmsvnc](https://github.com/signal-slot/kmsvnc) by Tasuku Suzuki, and keeps its history.
drmvnc's own code is under the MIT license ([LICENSE](LICENSE)).

The release binaries include LibVNCServer, which is under the GNU GPL version 2 or later, so the binaries as a whole are
distributed under the GPL version 2 or later; its text ships beside them as `COPYING.LibVNCServer`. The corresponding
source is this repository at the release's tag, with its submodule. libdrmtap is under the MIT license, zlib under the
zlib license, and libjpeg-turbo under the IJG and BSD-style licenses, and noVNC, built in for `--web`, under the MPL
2.0.
