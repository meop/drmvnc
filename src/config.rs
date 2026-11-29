use std::path::PathBuf;

use clap::Parser;

#[derive(Parser, Debug)]
#[command(
    name = "drmvnc",
    version,
    about = "VNC server for the physical screen, below any desktop session"
)]
pub struct Config {
    /// Capture device: /dev/dri/card* or /dev/fb*. Auto-detects if not given.
    #[arg(short, long)]
    pub device: Option<String>,

    /// VNC listen port
    #[arg(short, long, default_value_t = 5900)]
    pub port: u16,

    /// Maximum frames per second
    #[arg(short, long, default_value_t = 30)]
    pub fps: u32,

    /// VNC listen address: 0.0.0.0 for every IPv4 and IPv6 address
    #[arg(short, long, default_value = "0.0.0.0")]
    pub listen: String,

    /// Allow one viewer at a time and refuse the rest, instead of every viewer sharing the screen
    #[arg(long)]
    pub single_viewer: bool,

    /// File holding the VNC password (its first line; VNC uses 8 characters). No password if
    /// omitted.
    #[arg(long)]
    pub password_file: Option<PathBuf>,
}
