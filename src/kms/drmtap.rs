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
}

impl TapCapture {
    pub fn open(device: Option<&str>) -> Result<(Self, Vec<u8>)> {
        let config = TapConfig {
            device_path: device.map(str::to_owned),
            ..TapConfig::default()
        };
        let mut tap = DrmTap::open(Some(config)).map_err(|e| anyhow::anyhow!("{e}"))?;
        let frame = tap
            .grab_mapped()
            .map_err(|e| anyhow::anyhow!("{e}"))
            .context("first frame")?;
        let (width, height) = (frame.width(), frame.height());
        let mut data = Vec::new();
        convert(&frame, &mut data, width, height)?;
        if let Some(driver) = tap.gpu_driver() {
            tracing::info!("libdrmtap: {driver}, {width}x{height}");
        }
        drop(frame);
        Ok((Self { tap, width, height }, data))
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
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
