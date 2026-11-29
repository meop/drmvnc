use std::path::PathBuf;

use clap::{Parser, ValueEnum};

/// How viewers share the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Sharing {
    /// Each viewer's own request decides: one asking to share joins, one asking for the screen to itself
    /// disconnects the others (TightVNC's default)
    Client,
    /// Each viewer's own request decides, but one asking for the screen to itself is refused while others are
    /// connected, instead of disconnecting them
    ClientRefuse,
    /// The newest viewer takes over and the others are disconnected, as with RDP
    Takeover,
    /// Every viewer sees and drives the same screen
    Shared,
    /// The first viewer keeps the screen and later ones are refused
    Single,
}

#[derive(Parser, Debug)]
#[command(
    name = "drmvnc",
    version,
    about = "VNC server for the physical screen, below any desktop session"
)]
pub struct Config {
    /// Capture device: /dev/dri/card* or /dev/fb*. Auto-detects if not given.
    #[arg(short, long, env = "DRMVNC_DEVICE")]
    pub device: Option<String>,

    /// VNC listen port
    #[arg(short, long, default_value_t = 5900, env = "DRMVNC_PORT")]
    pub port: u16,

    /// Most frames per second captured; the monitor's refresh rate by default, up to 60
    #[arg(short, long, env = "DRMVNC_FPS")]
    pub fps: Option<u32>,

    /// The monitor to show, by its connector name (as HDMI-A-1); the first one showing by default
    #[arg(short, long, env = "DRMVNC_MONITOR")]
    pub monitor: Option<String>,

    /// Serve noVNC, built in, over HTTP, for viewers in a browser: http://<host>:<web-port>/
    #[arg(long, env = "DRMVNC_WEB")]
    pub web: bool,

    /// HTTP port for --web
    #[arg(long, default_value_t = 5800, env = "DRMVNC_WEB_PORT")]
    pub web_port: u16,

    /// VNC listen address: 0.0.0.0 for every IPv4 and IPv6 address
    #[arg(short, long, default_value = "0.0.0.0", env = "DRMVNC_LISTEN")]
    pub listen: String,

    /// What a new viewer does while another is connected
    #[arg(long, value_enum, default_value_t = Sharing::Client, env = "DRMVNC_SHARING")]
    pub sharing: Sharing,

    /// File holding the VNC password (its first line; VNC uses 8 characters). No password if
    /// omitted.
    #[arg(long, env = "DRMVNC_PASSWORD_FILE")]
    pub password_file: Option<PathBuf>,
}
