//! The hardware cursor, which the captured frame does not hold: its shape goes to viewers as a cursor, and where it
//! moves on the machine itself, its position.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use crate::kms::drmtap::CursorImage;

/// How long after a viewer's last pointer event the cursor counts as moved by the machine, not the viewer.
const VIEWER_QUIET: Duration = Duration::from_millis(300);

/// What changed since the last look.
#[derive(Debug, PartialEq)]
pub struct Update {
    /// A new shape, with its hotspot.
    pub shape: Option<(i32, i32)>,
    /// A position the machine moved the cursor to, by its hotspot.
    pub moved: Option<(i32, i32)>,
}

#[derive(Default)]
pub struct Tracker {
    shape: Option<u64>,
    hot: (i32, i32),
    pointer: Option<((i32, i32), Instant)>,
}

impl Tracker {
    /// A viewer moved the pointer to `pos`.
    pub fn pointer(&mut self, pos: (i32, i32), now: Instant) {
        self.pointer = Some((pos, now));
    }

    pub fn update(&mut self, img: &CursorImage, now: Instant) -> Update {
        let shape = shape_key(img);
        let mut update = Update {
            shape: None,
            moved: None,
        };
        let new_shape = self.shape != Some(shape);
        let viewer_active = self
            .pointer
            .is_some_and(|(_, at)| now.duration_since(at) < VIEWER_QUIET);
        let hot = match img.hotspot {
            Some(hot) => hot,
            // amdgpu, i915 and nvidia report no hotspot; where a viewer just put the pointer, the image sits at the
            // pointer minus the hotspot
            None => match self.pointer {
                Some((pos, _)) if viewer_active || new_shape => {
                    estimate_hotspot(pos, (img.x, img.y), img.width, img.height).unwrap_or(self.hot)
                }
                _ => self.hot,
            },
        };
        if new_shape || hot != self.hot {
            self.shape = Some(shape);
            self.hot = hot;
            update.shape = Some(hot);
        }
        if !img.pixels.is_empty() && !viewer_active {
            update.moved = Some((img.x + hot.0, img.y + hot.1));
        }
        update
    }
}

fn shape_key(img: &CursorImage) -> u64 {
    let mut h = DefaultHasher::new();
    (img.width, img.height, &img.pixels).hash(&mut h);
    h.finish()
}

/// LibVNCServer builds each update in a 32 KB buffer, and a cursor shape has to fit in it whole: its pixels at 4 bytes,
/// its 1-bit mask, and the headers. Larger shapes stall the connection, so they are not sent.
pub const MAX_SHAPE_BYTES: usize = 32768 - 64;

pub fn fits(width: u32, height: u32) -> bool {
    (width * height * 4 + width.div_ceil(8) * height) as usize <= MAX_SHAPE_BYTES
}

/// The cursor cut down to its visible pixels: hardware cursor planes are 64 to 256 pixels square, mostly transparent.
/// The image moves by the cut, and the hotspot the other way, so the click point stays put.
pub fn crop(img: CursorImage) -> CursorImage {
    let (w, h) = (img.width as usize, img.height as usize);
    if img.pixels.len() < w * h {
        return img;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for y in 0..h {
        for x in 0..w {
            if img.pixels[y * w + x] >> 24 != 0 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    if x0 >= x1 {
        return CursorImage {
            pixels: Vec::new(),
            ..img
        };
    }
    let pixels = (y0..y1)
        .flat_map(|y| img.pixels[y * w + x0..y * w + x1].iter().copied())
        .collect();
    CursorImage {
        x: img.x + x0 as i32,
        y: img.y + y0 as i32,
        hotspot: img.hotspot.map(|(hx, hy)| (hx - x0 as i32, hy - y0 as i32)),
        width: (x1 - x0) as u32,
        height: (y1 - y0) as u32,
        pixels,
    }
}

/// The hotspot that puts an image at `image` under a pointer at `pointer`, when the pointer falls inside it.
pub fn estimate_hotspot(
    pointer: (i32, i32),
    image: (i32, i32),
    width: u32,
    height: u32,
) -> Option<(i32, i32)> {
    let (dx, dy) = (pointer.0 - image.0, pointer.1 - image.1);
    ((0..width as i32).contains(&dx) && (0..height as i32).contains(&dy)).then_some((dx, dy))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(x: i32, y: i32, hotspot: Option<(i32, i32)>, fill: u32) -> CursorImage {
        CursorImage {
            x,
            y,
            hotspot,
            width: 4,
            height: 4,
            pixels: vec![fill; 16],
        }
    }

    #[test]
    fn hotspot_is_the_pointer_minus_the_image_corner() {
        assert_eq!(estimate_hotspot((105, 52), (100, 50), 4, 4), None);
        assert_eq!(estimate_hotspot((102, 51), (100, 50), 4, 4), Some((2, 1)));
        assert_eq!(estimate_hotspot((99, 51), (100, 50), 4, 4), None);
    }

    #[test]
    fn a_driver_hotspot_wins_and_a_shape_is_sent_once() {
        let mut t = Tracker::default();
        let now = Instant::now();
        let u = t.update(&img(10, 10, Some((1, 2)), 0xff00_0000), now);
        assert_eq!(u.shape, Some((1, 2)));
        assert_eq!(u.moved, Some((11, 12)));
        let u = t.update(&img(10, 10, Some((1, 2)), 0xff00_0000), now);
        assert_eq!(u.shape, None);
    }

    #[test]
    fn without_a_driver_hotspot_the_viewers_pointer_gives_it() {
        let mut t = Tracker::default();
        let now = Instant::now();
        t.pointer((12, 13), now);
        let u = t.update(&img(10, 10, None, 0xff00_0000), now);
        assert_eq!(u.shape, Some((2, 3)));
    }

    #[test]
    fn a_viewer_moving_the_pointer_is_not_echoed_back() {
        let mut t = Tracker::default();
        let now = Instant::now();
        t.pointer((12, 13), now);
        assert_eq!(t.update(&img(10, 10, None, 0xff00_0000), now).moved, None);
        let later = now + VIEWER_QUIET + Duration::from_millis(1);
        assert_eq!(
            t.update(&img(40, 40, None, 0xff00_0000), later).moved,
            Some((42, 43))
        );
    }

    #[test]
    fn crop_keeps_the_visible_pixels_and_the_click_point() {
        let mut pixels = vec![0u32; 256 * 256];
        pixels[10 * 256 + 20] = 0xff00_0000;
        pixels[30 * 256 + 40] = 0xff00_0000;
        let c = crop(CursorImage {
            x: 100,
            y: 200,
            hotspot: Some((20, 10)),
            width: 256,
            height: 256,
            pixels,
        });
        assert_eq!((c.x, c.y, c.width, c.height), (120, 210, 21, 21));
        assert_eq!(c.hotspot, Some((0, 0)));
        assert_eq!(c.pixels.len(), 21 * 21);
    }

    #[test]
    fn a_transparent_cursor_crops_to_hidden() {
        let c = crop(CursorImage {
            x: 0,
            y: 0,
            hotspot: None,
            width: 64,
            height: 64,
            pixels: vec![0; 64 * 64],
        });
        assert!(c.pixels.is_empty());
    }

    #[test]
    fn only_shapes_that_fit_libvncservers_buffer_are_sent() {
        assert!(fits(64, 64));
        assert!(fits(80, 80));
        assert!(!fits(96, 96));
        assert!(!fits(256, 256));
    }

    #[test]
    fn a_hidden_cursor_does_not_move() {
        let mut t = Tracker::default();
        let mut hidden = img(10, 10, Some((0, 0)), 0);
        hidden.pixels.clear();
        assert_eq!(t.update(&hidden, Instant::now()).moved, None);
    }
}
