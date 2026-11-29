mod config;
mod frame_diff;
mod input;
mod kms;
mod vnc;

use std::fs;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use clap::Parser;

use config::Config;
use frame_diff::DirtyTiles;
use input::keyboard::VirtualKeyboard;
use input::pointer::VirtualPointer;
use kms::capture;
use kms::drmtap::TapCapture;
use kms::fbdev::FbdevCapture;

/// A boxed capture function: writes one BGRA frame into the provided buffer.
/// Returns `true` if a new frame was captured, `false` if unchanged.
type CaptureFn = Box<dyn FnMut(bool, &mut Vec<u8>, Option<&DirtyTiles>) -> Result<bool>>;

/// A working capture: the screen's size, its first frame, and how to grab the next.
struct Capture {
    width: u32,
    height: u32,
    first: Vec<u8>,
    grab: CaptureFn,
}

/// Set up capture through libdrmtap, which reads tiled and compressed GPU scanouts.
fn try_tap_capture(device: Option<&str>) -> Result<Capture> {
    let (mut tap, first) = TapCapture::open(device)?;
    let (width, height) = tap.size();
    Ok(Capture {
        width,
        height,
        first,
        grab: Box::new(move |_force, dst, dt| tap.capture_into(dst, dt)),
    })
}

/// Set up capture through kmsvnc's own path, which maps linear framebuffers directly.
fn try_drm_capture(path: Option<&str>) -> Result<Capture> {
    let (card, outputs) = match path {
        Some(p) => capture::open_card_path(p)?,
        None => capture::open_card()?,
    };
    let output = &outputs[0];
    let (width, height) = (output.width, output.height);
    tracing::info!("Output: {} ({}x{})", output.connector_name, width, height);
    let mut capturer = capture::Capturer::new(card, output);
    let first = capturer
        .capture(true)?
        .context("first capture produced no frame")?;
    Ok(Capture {
        width,
        height,
        first,
        grab: Box::new(move |force, dst, dt| capturer.capture_into(dst, force, dt)),
    })
}

/// Set up capture for a specific fbdev device.
fn try_fbdev_capture(path: &str) -> Result<Capture> {
    let fbdev = FbdevCapture::open(path)?;
    let (width, height) = (fbdev.width(), fbdev.height());
    let first = fbdev.capture_frame()?;
    Ok(Capture {
        width,
        height,
        first,
        grab: Box::new(move |_force, dst, dt| {
            fbdev.capture_frame_into(dst)?;
            if let Some(dt) = dt {
                dt.set_all();
            }
            Ok(true)
        }),
    })
}

fn has_drm_card() -> bool {
    fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .any(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with("card"))
        })
}

/// Set up capture with fallback chain: libdrmtap -> DRM (PRIME/dumb) -> fbdev.
fn setup_capture(device: Option<&str>) -> Result<Capture> {
    let card = device.filter(|d| d.starts_with("/dev/dri/"));
    if device.is_none() || card.is_some() {
        match try_tap_capture(card) {
            Ok(c) => return Ok(c),
            Err(e) => tracing::debug!("libdrmtap capture failed: {e:#}"),
        }
        match try_drm_capture(card) {
            Ok(c) => return Ok(c),
            Err(e) => tracing::debug!("DRM capture failed: {e:#}"),
        }
    }
    if let Some(path) = device.filter(|d| !d.starts_with("/dev/dri/")) {
        return try_fbdev_capture(path);
    }
    // A DRM card's fbdev is the text console's buffer, which a desktop never draws into, so it is
    // only a fallback on a machine without one.
    if has_drm_card() {
        bail!("No DRM card is showing anything yet");
    }
    let mut fbs: Vec<_> = fs::read_dir("/dev")?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.starts_with("fb")))
        .collect();
    fbs.sort_by_key(|e| e.file_name());
    for entry in &fbs {
        let path = entry.path();
        match try_fbdev_capture(&path.to_string_lossy()) {
            Ok(c) => return Ok(c),
            Err(e) => tracing::debug!("fbdev {} failed: {e:#}", path.display()),
        }
    }
    bail!("No usable capture device: no /dev/dri/card* or /dev/fb* shows anything")
}

/// The virtual devices VNC input goes to; either may be missing, without uinput.
struct Inputs {
    pointer: Option<VirtualPointer>,
    keyboard: Option<VirtualKeyboard>,
}

impl Inputs {
    fn new() -> Self {
        let pointer = VirtualPointer::new()
            .inspect_err(|e| tracing::warn!("Pointer input disabled: {e:#}"))
            .ok();
        let keyboard = VirtualKeyboard::new()
            .inspect_err(|e| tracing::warn!("Keyboard input disabled: {e:#}"))
            .ok();
        Self { pointer, keyboard }
    }

    fn wake(&self) {
        if let Some(k) = &self.keyboard {
            if let Err(e) = k.wake() {
                tracing::warn!("Wake failed: {e}");
            }
        }
    }
}

/// Input from VNC clients, and the wake that a new client brings.
struct InputHandler {
    inputs: std::rc::Rc<std::cell::RefCell<Inputs>>,
}

impl vnc::Handler for InputHandler {
    fn pointer(&mut self, button_mask: u8, x: u16, y: u16, width: u32, height: u32) {
        if let Some(p) = self.inputs.borrow_mut().pointer.as_mut() {
            if let Err(e) = p.handle_pointer(button_mask, x, y, width, height) {
                tracing::warn!("Pointer event error: {e}");
            }
        }
    }

    fn key(&mut self, down: bool, keysym: u32) {
        if let Some(k) = &self.inputs.borrow().keyboard {
            if let Err(e) = k.handle_key(down, keysym) {
                tracing::warn!("Key event error: {e}");
            }
        }
    }

    fn client_connected(&mut self, host: &str) {
        tracing::info!("VNC client connected: {host}");
        self.inputs.borrow().wake();
    }

    fn client_gone(&mut self, host: &str) {
        tracing::info!("VNC client gone: {host}");
    }
}

fn read_password(config: &Config) -> Result<Option<String>> {
    let Some(path) = &config.password_file else {
        return Ok(None);
    };
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let password = text.trim_end_matches(['\r', '\n']).to_owned();
    if password.is_empty() {
        bail!("{} is empty", path.display());
    }
    if password.len() > 8 {
        tracing::warn!("VNC passwords are 8 characters; clients only check the first 8");
    }
    Ok(Some(password))
}

/// Wait until something is on screen, waking it every 2 s.
fn wait_for_capture(config: &Config, inputs: &Inputs) -> Capture {
    let mut tries = 0u32;
    loop {
        match setup_capture(config.device.as_deref()) {
            Ok(c) => return c,
            Err(e) => {
                if tries.is_multiple_of(30) {
                    tracing::warn!("Nothing to capture yet, waking the screen: {e:#}");
                }
                tries += 1;
                inputs.wake();
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    }
}

fn main() -> Result<()> {
    // RUST_LOG sets the level, info by default; colors only on a terminal, not in the journal
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .init();
    let config = Config::parse();
    check_permissions();

    let password = read_password(&config)?;
    if password.is_none() {
        tracing::warn!("No --password-file: anyone who can reach the port gets the screen");
    }
    let listen: IpAddr = config
        .listen
        .parse()
        .with_context(|| format!("listen address {}", config.listen))?;

    let inputs = std::rc::Rc::new(std::cell::RefCell::new(Inputs::new()));
    let mut cap = wait_for_capture(&config, &inputs.borrow());
    let first = std::mem::take(&mut cap.first);
    let mut server = vnc::Server::new(
        cap.width,
        cap.height,
        first,
        listen,
        config.port,
        password.as_deref(),
        config.sharing,
        Box::new(InputHandler {
            inputs: inputs.clone(),
        }),
    )?;
    tracing::info!(
        "VNC server listening on {}:{} ({}x{})",
        config.listen,
        config.port,
        cap.width,
        cap.height
    );

    let frame_time = Duration::from_micros(1_000_000 / u64::from(config.fps.max(1)));
    let mut dirty = DirtyTiles::new(cap.width, cap.height);
    let mut failing_since: Option<Instant> = None;
    let mut last_wake = Instant::now();
    let mut stats = Stats::new();
    loop {
        let start = Instant::now();
        if server.clients() > 0 {
            let grab_start = Instant::now();
            let grabbed = (cap.grab)(false, server.frame_mut(), Some(&dirty));
            stats.grab(grab_start.elapsed());
            match grabbed {
                Ok(changed) => {
                    failing_since = None;
                    if changed {
                        let rects = dirty.drain_to_rects();
                        stats.changed(rects.len());
                        server.frame_written(&rects);
                    }
                }
                Err(e) => {
                    // The screen went off, or changed size or mode: keep showing the last frame
                    // and set capture up again once something is on screen.
                    if failing_since.is_none() {
                        tracing::info!("Capture stopped, setting it up again: {e:#}");
                        failing_since = Some(start);
                    }
                    match setup_capture(config.device.as_deref()) {
                        Ok(mut c) => {
                            tracing::info!("Capturing again at {}x{}", c.width, c.height);
                            let frame = std::mem::take(&mut c.first);
                            dirty = DirtyTiles::new(c.width, c.height);
                            server.resize(c.width, c.height, frame);
                            cap = c;
                            failing_since = None;
                        }
                        Err(_) if last_wake.elapsed() >= Duration::from_secs(2) => {
                            inputs.borrow().wake();
                            last_wake = Instant::now();
                        }
                        Err(_) => {}
                    }
                }
            }
        }
        let wait = if server.clients() > 0 {
            frame_time.saturating_sub(start.elapsed())
        } else {
            Duration::from_millis(200)
        };
        let serve_start = Instant::now();
        server.process(wait.as_micros().max(1000) as i64);
        stats.served(serve_start.elapsed(), server.clients());
    }
}

/// What a capture loop spent its time on, logged every 10 s at debug level while clients are connected.
struct Stats {
    since: Instant,
    grabs: u32,
    grab_time: Duration,
    changed: u32,
    tiles: usize,
    serve_time: Duration,
}

impl Stats {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            grabs: 0,
            grab_time: Duration::ZERO,
            changed: 0,
            tiles: 0,
            serve_time: Duration::ZERO,
        }
    }

    fn grab(&mut self, took: Duration) {
        self.grabs += 1;
        self.grab_time += took;
    }

    fn changed(&mut self, tiles: usize) {
        self.changed += 1;
        self.tiles += tiles;
    }

    fn served(&mut self, took: Duration, clients: usize) {
        self.serve_time += took;
        let elapsed = self.since.elapsed();
        if elapsed < Duration::from_secs(10) {
            return;
        }
        if clients > 0 && self.grabs > 0 {
            tracing::debug!(
                "last {:.0}s: {} grabs, {:.1} ms each, {} changed ({} tiles), {:.0} ms serving",
                elapsed.as_secs_f64(),
                self.grabs,
                self.grab_time.as_secs_f64() * 1000.0 / f64::from(self.grabs),
                self.changed,
                self.tiles,
                self.serve_time.as_secs_f64() * 1000.0,
            );
        }
        *self = Self::new();
    }
}

/// Check for required capabilities and permissions, warn early on problems.
fn check_permissions() {
    if !has_cap_sys_admin() {
        tracing::warn!(
            "Process lacks CAP_SYS_ADMIN, which reading another process's framebuffer needs: \
             run drmvnc as root"
        );
    }
    if fs::OpenOptions::new()
        .write(true)
        .open("/dev/uinput")
        .is_err()
    {
        tracing::warn!(
            "/dev/uinput cannot be opened for writing, so input is disabled: \
             load the module (modprobe uinput) and run drmvnc as root"
        );
    }
}

/// Check whether the current process has CAP_SYS_ADMIN in its effective set.
fn has_cap_sys_admin() -> bool {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return false;
    };
    status
        .lines()
        .find_map(|l| l.strip_prefix("CapEff:\t"))
        .and_then(|hex| u64::from_str_radix(hex.trim(), 16).ok())
        .is_some_and(|caps| caps & (1 << 21) != 0)
}
