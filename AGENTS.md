# AGENTS.md

## After every code change

Run all four — do not skip any:

```sh
cargo build --release
cargo test
cargo fmt --all
cargo clippy --all-targets -- -D warnings
```

Markdown is formatted with dprint: `dprint fmt`, settings in `dprint.json`; CI runs `dprint check`.

The build needs cmake, nasm (libjpeg-turbo's SIMD), clang (bindgen) and the headers of libdrm, EGL and GLES, and the
LibVNCServer submodule checked out (`git submodule update --init --recursive`; noVNC is a submodule of LibVNCServer's).
On a host without them, build in a distro container that has them.

## Comments

No comment explains why code does what it does where a unit test can show it: the test is the explanation, and it fails
when the reasoning stops holding. A comment is only for what no test can show.

## Keeping this file current

Update this file whenever a source file is added, removed or renamed, a dependency is added or compiled in differently,
or a convention changes — do not wait to be asked. If you notice a discrepancy between this file and the code, fix the
file immediately.

Update `README.md` when user-visible behavior changes: an option, the unit, what the binary needs from the host.

## What comes from the host

Everything is compiled in (LibVNCServer, libjpeg-turbo, zlib, libdrmtap, noVNC's files) except glibc, libgcc, libdrm,
and EGL/GLES, which libdrmtap loads at runtime because they are the graphics driver. CI's release build checks the
binary's shared libraries against that list. A new dependency is compiled in from a pinned source, not linked from the
host.

The release binaries include LibVNCServer (GPL-2.0-or-later), so they are distributed under the GPL and ship its
`COPYING`; drmvnc's own code is MIT.

## Publishing

To cut a release: bump `version` in `Cargo.toml` and push to `main`. A version with a pre-release part (`0.2.0-rc.1`) is
published as a GitHub prerelease; one without, as a release.

The CI pipeline (`.github/workflows/pipeline.yaml`) runs: Version check (skips the release if `v<version>` already
exists) → Validate (fmt + clippy) and Target (Test then Build, for x86_64 and aarch64 on Ubuntu 24.04, with a supported
glibc baseline of 2.39) → Publish, which signs `SHA256SUMS`, creates a GPG-signed tag `v<version>` and publishes the
archives to a public GitHub release. Requires the `GPG_PRIVATE_KEY` and `GPG_PASSPHRASE` repository secrets. Never
create the tag by hand.

Compatibility targets are the latest stable major releases of Debian and Rocky Linux, currently Debian 13 and Rocky
Linux 10. Before raising the release build baseline, check both distros' glibc and host library requirements; retain a
pinned build image when a newer runner would exceed either target. The runner's compiler can stay current. General
validation uses `ubuntu-latest`; both native release/test targets stay on Ubuntu 24.04 to cover that baseline.

## Layout

| file                      | what it is                                                                                                                                                                                                                                                                                                  |
| ------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `src/main.rs`             | startup, capture setup and its fallbacks (libdrmtap, then a direct linear map, then fbdev on a machine without DRM), waiting for and waking a blank screen, and the loop: capture between `rfbProcessEvents` calls on one thread, setting capture up again when the screen changes                          |
| `src/config.rs`           | the command line, and the sharing modes                                                                                                                                                                                                                                                                     |
| `src/vnc.rs`              | the LibVNCServer screen: the framebuffer, listening, password, sharing mode, the cursor, noVNC's HTTP, and the callbacks that hand input to the handler                                                                                                                                                     |
| `src/cursor.rs`           | the hardware cursor: cropped to its visible pixels, sent as a shape when it fits LibVNCServer's 32 KB update buffer, its hotspot estimated from the viewer's pointer where the driver gives none, and moves on the machine itself sent as positions                                                         |
| `src/web.rs`              | noVNC from LibVNCServer's `webclients`, built in with `include_dir`, and the start page in `contrib/web/index.vnc`, written out for `--web`                                                                                                                                                                 |
| `src/frame_diff.rs`       | the 64-pixel tiles that changed since the last frame                                                                                                                                                                                                                                                        |
| `src/kms/drmtap.rs`       | capture through libdrmtap: detiled, 8-bit, linear frames from any GPU                                                                                                                                                                                                                                       |
| `src/kms/capture.rs`      | capture by mapping a linear framebuffer directly (PRIME or dumb buffer)                                                                                                                                                                                                                                     |
| `src/kms/fbdev.rs`        | capture from `/dev/fb*`, used only where there is no DRM card                                                                                                                                                                                                                                               |
| `src/kms/pixel_format.rs` | DRM pixel formats to BGRX, and the tile-by-tile copy that finds what changed                                                                                                                                                                                                                                |
| `src/kms/card.rs`         | opening a DRM card                                                                                                                                                                                                                                                                                          |
| `src/input/keyboard.rs`   | the virtual keyboard: X11 keysyms to Linux key codes, and the Shift tap that wakes the screen                                                                                                                                                                                                               |
| `src/input/pointer.rs`    | the virtual absolute mouse: buttons, wheels, positions scaled to the device's range                                                                                                                                                                                                                         |
| `crates/libvncserver-sys` | LibVNCServer 0.9.15 from the `libvncserver` submodule, built by cmake as a static library with zlib (from `libz-sys`) and libjpeg-turbo 3.2.1 from the `libjpeg-turbo` submodule (static, SIMD required), with websockets for noVNC, without TLS or crypto libraries, and bindgen's bindings to `rfb/rfb.h` |
| `flake.nix`               | the Nix package, built from source with the submodules, its runpath pointing at NixOS's graphics driver, and the NixOS module `services.drmvnc`                                                                                                                                                             |
| `contrib/drmvnc.service`  | the systemd unit; the NixOS module in `flake.nix` sets up the same one                                                                                                                                                                                                                                      |

## Testing on a real host

drmvnc needs root, a DRM card showing something, and `/dev/uinput`. A run bound to `127.0.0.1` without a password is
safe to try on a machine in use; a VNC client on the same machine connects to it.
