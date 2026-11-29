use anyhow::{Context, Result};
use drm_fourcc::DrmFourcc;
use libdrmtap::{Config as TapConfig, DrmTap};

use super::pixel_format;
use crate::frame_diff::DirtyTiles;

/// Capture through libdrmtap, which detiles and decompresses GPU scanouts (AMD, Intel, NVIDIA)
/// through EGL and reduces 10-bit and HDR formats to 8 bits, so what comes out is always linear.
pub struct TapCapture {
    tap: DrmTap,
    width: u32,
    height: u32,
    refresh_hz: Option<u32>,
}

/// The hardware cursor: a plane of its own, so not in the captured frame.
pub struct CursorImage {
    /// The image's top-left corner on the screen.
    pub x: i32,
    pub y: i32,
    /// The hotspot, when the driver says where it is.
    pub hotspot: Option<(i32, i32)>,
    pub width: u32,
    pub height: u32,
    /// ARGB8888, premultiplied; empty when the cursor is hidden.
    pub pixels: Vec<u32>,
}

impl TapCapture {
    /// Open the card's capture, on the output named `monitor` (a connector, as `HDMI-A-1`) or the first one showing.
    pub fn open(device: Option<&str>, monitor: Option<&str>) -> Result<(Self, Vec<u8>)> {
        let mut config = TapConfig {
            device_path: device.map(str::to_owned),
            ..TapConfig::default()
        };
        if let Some(name) = monitor {
            let mut probe = DrmTap::open(Some(TapConfig {
                device_path: device.map(str::to_owned),
                ..TapConfig::default()
            }))
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            let displays = probe.list_displays().map_err(|e| anyhow::anyhow!("{e}"))?;
            let display = displays
                .iter()
                .find(|d| d.name.eq_ignore_ascii_case(name))
                .with_context(|| {
                    let names: Vec<&str> = displays.iter().map(|d| d.name.as_str()).collect();
                    format!("no monitor {name}; showing: {}", names.join(", "))
                })?;
            config.crtc_id = display.crtc_id;
        }
        let mut tap = DrmTap::open(Some(config)).map_err(|e| anyhow::anyhow!("{e}"))?;
        let frame = tap
            .grab_mapped()
            .map_err(|e| anyhow::anyhow!("{e}"))
            .context("first frame")?;
        let (width, height) = (frame.width(), frame.height());
        let mut data = Vec::new();
        convert(&frame, &mut data, width, height)?;
        drop(frame);
        let refresh_hz = tap
            .crtc_refresh()
            .ok()
            .flatten()
            .and_then(|(num, den)| (den > 0).then(|| ((num + den / 2) / den) as u32))
            .filter(|&hz| hz > 0);
        if let Some(driver) = tap.gpu_driver() {
            tracing::info!(
                "libdrmtap: {driver}, {width}x{height} at {}",
                refresh_hz.map_or("an unknown refresh rate".to_owned(), |hz| format!(
                    "{hz} Hz"
                ))
            );
        }
        Ok((
            Self {
                tap,
                width,
                height,
                refresh_hz,
            },
            data,
        ))
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn refresh_hz(&self) -> Option<u32> {
        self.refresh_hz
    }

    /// The hardware cursor's image and position, or `None` when it cannot be read.
    pub fn cursor(&mut self) -> Option<CursorImage> {
        let cursor = self.tap.get_cursor().ok()?;
        let pixels = if cursor.visible() {
            cursor.pixels().map(<[u32]>::to_vec).unwrap_or_default()
        } else {
            Vec::new()
        };
        Some(CursorImage {
            x: cursor.x(),
            y: cursor.y(),
            hotspot: (cursor.hotspot_from_driver() == Some(true))
                .then(|| (cursor.hot_x(), cursor.hot_y())),
            width: cursor.width(),
            height: cursor.height(),
            pixels,
        })
    }

    /// Grab a frame into `dst`, marking the tiles that changed. Returns whether any did.
    pub fn capture_into(
        &mut self,
        dst: &mut Vec<u8>,
        dirty_tiles: Option<&DirtyTiles>,
    ) -> Result<bool> {
        let frame = self.tap.grab_mapped().map_err(|e| anyhow::anyhow!("{e}"))?;
        if frame.width() != self.width || frame.height() != self.height {
            anyhow::bail!(
                "screen changed size from {}x{} to {}x{}",
                self.width,
                self.height,
                frame.width(),
                frame.height()
            );
        }
        let format = fourcc(frame.format())?;
        let raw = frame.data().context("frame has no mapped pixels")?;
        let expected = (self.width * self.height * 4) as usize;
        if let Some(dt) = dirty_tiles {
            if pixel_format::is_direct_copy(format) && dst.len() == expected {
                return Ok(pixel_format::copy_rows_incremental(
                    dst,
                    raw,
                    self.width,
                    self.height,
                    frame.stride(),
                    dt,
                ));
            }
        }
        convert(&frame, dst, self.width, self.height)?;
        if let Some(dt) = dirty_tiles {
            dt.set_all();
        }
        Ok(true)
    }
}

fn fourcc(code: u32) -> Result<DrmFourcc> {
    DrmFourcc::try_from(code).map_err(|_| anyhow::anyhow!("unknown pixel format 0x{code:08x}"))
}

fn convert(frame: &libdrmtap::Frame, dst: &mut Vec<u8>, width: u32, height: u32) -> Result<()> {
    let raw = frame.data().context("frame has no mapped pixels")?;
    pixel_format::convert_to_bgra_into(
        dst,
        raw,
        width,
        height,
        frame.stride(),
        fourcc(frame.format())?,
    )
    .map_err(|e| anyhow::anyhow!(e))
}
