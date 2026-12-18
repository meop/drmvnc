# AGENTS.md

drmvnc is a VNC server for the physical screen, below any desktop session. The README says what it does; read
`docs/DESIGN.md` before changing how it works.

## After every code change

```sh
cargo build --release
cargo test
cargo fmt --all
cargo clippy --all-targets -- -D warnings
dprint fmt
dprint check
```

CI runs fmt, clippy, test (with `--locked`) and `dprint check`. The build needs cmake, nasm (libjpeg-turbo's SIMD,
required), clang (bindgen) and the headers of libdrm, EGL and GLES, and the LibVNCServer submodule checked out (`git
submodule update --init --recursive`; noVNC is a submodule of LibVNCServer's). On a host without them, build in a distro
container that has them.

## Testing on a real host

drmvnc needs root, a DRM card showing something, and `/dev/uinput`. A run bound to `127.0.0.1` without a password is
safe to try on a machine in use; a VNC client on the same machine connects to it.

## Where the code misleads

- Everything runs on one thread, so capture, framebuffer writes and LibVNCServer's input callbacks never race. Do not
  add a thread or a lock; read DESIGN.md, "Invariants", first.
- Capture setup has three paths and a retry. Read DESIGN.md, "Choosing a capture" and "Recovering libdrmtap", before
  changing `setup_capture` or the loop in `main.rs`. `--monitor` skips the fallbacks on purpose, and fbdev is used only
  where there is no DRM card.
- Capture writes BGRX into the framebuffer LibVNCServer points at, and marks changed 64-pixel tiles in `DirtyTiles`.
  Writing the frame without marking tiles sends nothing to viewers.
- A cursor shape larger than LibVNCServer's 32 KB update buffer stalls the connection. Read DESIGN.md, "The cursor",
  before changing `src/cursor.rs`.
- The sharing modes are TightVNC's flags, pinned by a test in `src/vnc.rs`. Keep them that way.
- A uinput key code the keyboard did not declare is dropped by the kernel; the keyboard declares every code up to 255.
- The noVNC files come from the LibVNCServer submodule through `include_dir`, so web builds fail without it.

## Dependencies

Everything is compiled in from pinned sources (LibVNCServer 0.9.15, libjpeg-turbo 3.2.1, zlib, libdrmtap) except glibc,
libgcc, libdrm, and EGL/GLES, which libdrmtap loads at runtime because they are the graphics driver. A new dependency is
compiled in, not linked from the host. CI's release build checks the binary's shared libraries against that list. The
README names the pinned versions; update it when a submodule moves.

The release binaries include LibVNCServer (GPL-2.0-or-later), so they are distributed under the GPL and ship its
`COPYING`; drmvnc's own code is MIT.

## Keeping in step

- A new option goes in `src/config.rs` with its `DRMVNC_<OPTION>` environment name, the README's options table, and the
  NixOS module in `flake.nix` where the unit should expose it.
- `contrib/drmvnc.service` and the NixOS module in `flake.nix` run the same hardened unit; change both together.

## Publishing

The version is `version` in `Cargo.toml`. CI (`.github/workflows/pipeline.yaml`) tags and publishes a version with no
tag yet: from `main` for a release, from an `rc-` branch for a pre-release. Version check, then Validate (fmt, dprint,
clippy) and Target (test, then build, for x86_64 and aarch64 on Ubuntu 24.04), then Publish: signed `SHA256SUMS`, a
GPG-signed `v<version>` tag, a public GitHub release.

Release binaries target the latest stable Debian and Rocky Linux, built on Ubuntu 24.04 for its glibc 2.39. Read
DESIGN.md, "Decisions", before raising that baseline.
