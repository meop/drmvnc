mod config;
mod cursor;
mod frame_diff;
mod input;
mod kms;
mod vnc;
mod web;

use std::cell::{Cell, RefCell};
use std::fs;
use std::net::IpAddr;
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use clap::Parser;

use config::Config;
use frame_diff::DirtyTiles;
use input::keyboard::VirtualKeyboard;
use input::pointer::VirtualPointer;
use kms::capture;
use kms::drmtap::{CursorImage, TapCapture};
use kms::fbdev::FbdevCapture;

/// Writes one BGRA frame into the buffer; `false` if it is unchanged.
type CaptureFn = Box<dyn FnMut(bool, &mut Vec<u8>, Option<&DirtyTiles>) -> Result<bool>>;

/// A working capture: the screen's size, its first frame, and how to grab the next.
struct Capture {
    width: u32,
    height: u32,
    first: Vec<u8>,
    grab: CaptureFn,
    /// The monitor's refresh rate, where it is known.
    refresh_hz: Option<u32>,
    /// The hardware cursor, where the capture can read it.
    cursor: Option<Box<dyn FnMut() -> Option<CursorImage>>>,
    retry_tap: bool,
}

/// Set up capture through libdrmtap, which reads tiled and compressed GPU scanouts, and the cursor.
fn try_tap_capture(device: Option<&str>, monitor: Option<&str>) -> Result<Capture> {
    let (tap, first) = TapCapture::open(device, monitor)?;
    let (width, height) = tap.size();
    let refresh_hz = tap.refresh_hz();
    let tap = Rc::new(RefCell::new(tap));
    let cursor_tap = tap.clone();
    Ok(Capture {
        width,
        height,
        first,
        grab: Box::new(move |_force, dst, dt| tap.borrow_mut().capture_into(dst, dt)),
        refresh_hz,
        cursor: Some(Box::new(move || cursor_tap.borrow_mut().cursor())),
        retry_tap: false,
    })
}

/// Set up capture by mapping linear framebuffers directly.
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
        refresh_hz: None,
        cursor: None,
        retry_tap: true,
    })
}

/// Set up capture for a specific fbdev device.
fn try_fbdev_capture(path: &str, retry_tap: bool) -> Result<Capture> {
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
        refresh_hz: None,
        cursor: None,
        retry_tap,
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
fn setup_capture(device: Option<&str>, monitor: Option<&str>) -> Result<Capture> {
    let card = device.filter(|d| d.starts_with("/dev/dri/"));
    if monitor.is_some() {
        // only libdrmtap picks a monitor; the fallbacks would show another one
        return try_tap_capture(card, monitor);
    }
    if device.is_none() || card.is_some() {
        let tap_error = match try_tap_capture(card, None) {
            Ok(c) => return Ok(c),
            Err(e) => e,
        };
        match try_drm_capture(card) {
            Ok(c) => {
                tracing::info!(
                    "Using direct DRM capture while libdrmtap is unavailable: {tap_error:#}"
                );
                return Ok(c);
            }
            Err(e) => tracing::debug!("DRM capture failed: {e:#}; libdrmtap: {tap_error:#}"),
        }
    }
    if let Some(path) = device.filter(|d| !d.starts_with("/dev/dri/")) {
        return try_fbdev_capture(path, false);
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
        match try_fbdev_capture(&path.to_string_lossy(), true) {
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

/// Where a viewer put the pointer, and when.
type ViewerPointer = ((i32, i32), Instant);

/// Input from VNC clients, and the wake that a new client brings.
struct InputHandler {
    inputs: Rc<RefCell<Inputs>>,
    /// Where a viewer last put the pointer, and when.
    pointer: Rc<Cell<Option<ViewerPointer>>>,
}

impl vnc::Handler for InputHandler {
    fn pointer(&mut self, button_mask: u8, x: u16, y: u16, width: u32, height: u32) {
        self.pointer
            .set(Some(((i32::from(x), i32::from(y)), Instant::now())));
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
        match setup_capture(config.device.as_deref(), config.monitor.as_deref()) {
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
    // RUST_LOG sets the level, info by default; colors only on a terminal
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

    let web_dir = if config.web {
        let dir = web::default_dir();
        web::write(&dir)?;
        Some(dir)
    } else {
        None
    };

    let inputs = Rc::new(RefCell::new(Inputs::new()));
    let viewer_pointer = Rc::new(Cell::new(None));
    let mut cap = wait_for_capture(&config, &inputs.borrow());
    let first = std::mem::take(&mut cap.first);
    let mut server = vnc::Server::new(
        cap.width,
        cap.height,
        first,
        vnc::Options {
            listen,
            port: config.port,
            password: password.as_deref(),
            sharing: config.sharing,
            web: web_dir.clone().map(|dir| (dir, config.web_port)),
        },
        Box::new(InputHandler {
            inputs: inputs.clone(),
            pointer: viewer_pointer.clone(),
        }),
    )?;
    if let Some(dir) = &web_dir {
        tracing::info!(
            "noVNC on HTTP port {}, from {}",
            config.web_port,
            dir.display()
        );
    }
    tracing::info!(
        "VNC server listening on {}:{} ({}x{})",
        config.listen,
        config.port,
        cap.width,
        cap.height
    );

    let mut frame_time = frame_time(&config, &cap);
    let mut cursor = cursor::Tracker::default();
    let mut dirty = DirtyTiles::new(cap.width, cap.height);
    let mut failing_since: Option<Instant> = None;
    let mut last_wake = Instant::now();
    let mut next_tap_attempt = None;
    let mut stats = Stats::new();
    loop {
        let start = Instant::now();
        let mut replacement = None;
        let has_viewers = server.clients() > 0;
        if !has_viewers {
            next_tap_attempt = None;
        } else if cap.retry_tap && next_tap_attempt.is_none_or(|next| start >= next) {
            replacement = try_tap_capture(config.device.as_deref(), config.monitor.as_deref()).ok();
            next_tap_attempt = Some(Instant::now() + Duration::from_secs(2));
        }
        if replacement.is_none() && has_viewers {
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
                    if let Some(img) = cap
                        .cursor
                        .as_mut()
                        .and_then(|read| read())
                        .map(cursor::crop)
                    {
                        if let Some((pos, at)) = viewer_pointer.get() {
                            cursor.pointer(pos, at);
                        }
                        let update = cursor.update(&img, Instant::now());
                        if let Some(hot) = update.shape {
                            if cursor::fits(img.width, img.height) {
                                server.set_cursor(img.width, img.height, hot, &img.pixels);
                            } else {
                                tracing::debug!(
                                    "cursor {}x{} too large to send as a shape",
                                    img.width,
                                    img.height
                                );
                                server.set_cursor(0, 0, (0, 0), &[]);
                            }
                        }
                        if let Some((x, y)) = update.moved {
                            server.move_cursor(x, y);
                        }
                    }
                }
                Err(e) => {
                    // The screen went off, or changed size or mode: keep showing the last frame
                    // and set capture up again once something is on screen.
                    if failing_since.is_none() {
                        tracing::info!("Capture stopped, setting it up again: {e:#}");
                        failing_since = Some(start);
                    }
                    match setup_capture(config.device.as_deref(), config.monitor.as_deref()) {
                        Ok(c) => {
                            replacement = Some(c);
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
        if let Some(mut c) = replacement {
            tracing::info!("Capturing at {}x{}", c.width, c.height);
            let frame = std::mem::take(&mut c.first);
            dirty = DirtyTiles::new(c.width, c.height);
            server.resize(c.width, c.height, frame);
            cap = c;
            frame_time = self::frame_time(&config, &cap);
            cursor = cursor::Tracker::default();
            failing_since = None;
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

/// The time between captures: --fps, or the monitor's refresh rate up to 60, or 30 where neither is known.
fn frame_time(config: &Config, cap: &Capture) -> Duration {
    let fps = frames_per_second(config.fps, cap.refresh_hz);
    tracing::info!("Capturing at up to {fps} frames per second");
    Duration::from_micros(1_000_000 / u64::from(fps))
}

fn frames_per_second(asked: Option<u32>, refresh_hz: Option<u32>) -> u32 {
    asked
        .unwrap_or_else(|| refresh_hz.map_or(30, |hz| hz.min(60)))
        .max(1)
}

/// What a capture loop spent its time on.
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

#[cfg(test)]
mod tests {
    use super::frames_per_second;

    #[test]
    fn the_monitor_sets_the_frame_rate_up_to_60_unless_asked() {
        assert_eq!(frames_per_second(None, Some(60)), 60);
        assert_eq!(frames_per_second(None, Some(144)), 60);
        assert_eq!(frames_per_second(None, Some(50)), 50);
        assert_eq!(frames_per_second(None, None), 30);
        assert_eq!(frames_per_second(Some(120), Some(60)), 120);
        assert_eq!(frames_per_second(Some(0), None), 1);
    }
}
