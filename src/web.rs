//! noVNC, built into the binary: with --web it is written out to a directory LibVNCServer's HTTP server serves, so
//! a browser opens the screen with nothing else installed.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use include_dir::{include_dir, Dir};

static NOVNC_APP: Dir =
    include_dir!("$CARGO_MANIFEST_DIR/crates/libvncserver-sys/libvncserver/webclients/novnc/app");
static NOVNC_CORE: Dir =
    include_dir!("$CARGO_MANIFEST_DIR/crates/libvncserver-sys/libvncserver/webclients/novnc/core");
static NOVNC_VENDOR: Dir = include_dir!(
    "$CARGO_MANIFEST_DIR/crates/libvncserver-sys/libvncserver/webclients/novnc/vendor"
);
const NOVNC_FILES: [(&str, &[u8]); 3] = [
    (
        "vnc.html",
        include_bytes!("../crates/libvncserver-sys/libvncserver/webclients/novnc/vnc.html"),
    ),
    (
        "vnc_lite.html",
        include_bytes!("../crates/libvncserver-sys/libvncserver/webclients/novnc/vnc_lite.html"),
    ),
    (
        "LICENSE.txt",
        include_bytes!("../crates/libvncserver-sys/libvncserver/webclients/novnc/LICENSE.txt"),
    ),
];
const INDEX: &str = include_str!("../contrib/web/index.vnc");

/// Where the files go: the service's cache directory, or the system's temporary one.
pub fn default_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("drmvnc-web")
}

/// Write noVNC and drmvnc's start page to `dir`, replacing what an older drmvnc left there.
pub fn write(dir: &Path) -> Result<()> {
    if dir.exists() {
        fs::remove_dir_all(dir).with_context(|| format!("clear {}", dir.display()))?;
    }
    let novnc = dir.join("novnc");
    for (name, tree) in [
        ("app", &NOVNC_APP),
        ("core", &NOVNC_CORE),
        ("vendor", &NOVNC_VENDOR),
    ] {
        let to = novnc.join(name);
        fs::create_dir_all(&to)?;
        tree.extract(&to)
            .with_context(|| format!("write {}", to.display()))?;
    }
    for (name, bytes) in NOVNC_FILES {
        fs::write(novnc.join(name), bytes)?;
    }
    fs::write(dir.join("index.vnc"), INDEX)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_novnc_and_the_start_page() {
        let dir = std::env::temp_dir().join(format!("drmvnc-web-test-{}", std::process::id()));
        write(&dir).unwrap();
        assert!(dir.join("index.vnc").is_file());
        assert!(dir.join("novnc/vnc.html").is_file());
        assert!(dir.join("novnc/core/rfb.js").is_file());
        assert!(dir.join("novnc/app/ui.js").is_file());
        // a second run replaces the first
        write(&dir).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_start_page_opens_novnc_on_the_vnc_port() {
        assert!(INDEX.contains("novnc/vnc.html?autoconnect=true"));
        assert!(INDEX.contains("\"$PORT\""));
        assert!(INDEX.contains("get(\"port\")"));
    }
}
