//! The VNC server: LibVNCServer, driven from this thread with `rfbProcessEvents`, so input
//! callbacks and framebuffer writes never race.

use std::ffi::{c_char, c_int, c_void, CString};
use std::net::IpAddr;
use std::path::PathBuf;
use std::ptr;

use anyhow::{bail, Result};
use libvncserver_sys as rfb;

use crate::config::Sharing;
use crate::frame_diff::DirtyRect;

/// What the server hands its callbacks to.
pub trait Handler {
    fn pointer(&mut self, button_mask: u8, x: u16, y: u16, width: u32, height: u32);
    fn key(&mut self, down: bool, keysym: u32);
    fn client_connected(&mut self, host: &str);
    fn client_gone(&mut self, host: &str);
}

struct State {
    handler: Box<dyn Handler>,
    width: u32,
    height: u32,
    clients: usize,
}

/// How the server listens and whom it lets in.
pub struct Options<'a> {
    pub listen: IpAddr,
    pub port: u16,
    pub password: Option<&'a str>,
    pub sharing: Sharing,
    /// noVNC's directory and the HTTP port that serves it, for viewers in a browser.
    pub web: Option<(PathBuf, u16)>,
}

pub struct Server {
    screen: rfb::rfbScreenInfoPtr,
    state: Box<State>,
    fb: Vec<u8>,
    // Kept alive for as long as the screen points at them.
    _name: CString,
    _password: Option<CString>,
    _passwords: Box<[*mut c_char; 2]>,
    _listen6: Option<CString>,
    _web_dir: Option<CString>,
}

impl Server {
    pub fn new(
        width: u32,
        height: u32,
        frame: Vec<u8>,
        options: Options,
        handler: Box<dyn Handler>,
    ) -> Result<Self> {
        let Options {
            listen,
            port,
            password,
            sharing,
            web,
        } = options;
        // LibVNCServer's own notes (each encoding a client offers that it lacks, per-client statistics) are debug
        // detail; its errors print regardless
        unsafe { rfb::rfbLogEnable(c_int::from(tracing::enabled!(tracing::Level::DEBUG))) };
        let screen = unsafe {
            rfb::rfbGetScreen(
                ptr::null_mut(),
                ptr::null_mut(),
                width as c_int,
                height as c_int,
                8,
                3,
                4,
            )
        };
        if screen.is_null() {
            bail!("rfbGetScreen failed");
        }
        let name = CString::new("drmvnc").unwrap();
        let password = match password {
            Some(p) if !p.is_empty() => Some(CString::new(p)?),
            _ => None,
        };
        let mut passwords: Box<[*mut c_char; 2]> = Box::new([ptr::null_mut(); 2]);
        let mut state = Box::new(State {
            handler,
            width,
            height,
            clients: 0,
        });
        let mut listen6 = None;
        let mut web_dir = None;
        let mut fb = frame;
        unsafe {
            let s = &mut *screen;
            s.frameBuffer = fb.as_mut_ptr().cast();
            set_bgrx(s);
            s.desktopName = name.as_ptr();
            s.screenData = (&mut *state as *mut State).cast::<c_void>();
            let flags = sharing_flags(sharing);
            s.alwaysShared = rfb::rfbBool::from(flags.always_shared);
            s.neverShared = rfb::rfbBool::from(flags.never_shared);
            s.dontDisconnect = rfb::rfbBool::from(flags.dont_disconnect);
            s.ptrAddEvent = Some(on_pointer);
            s.kbdAddEvent = Some(on_key);
            s.newClientHook = Some(on_new_client);
            s.port = c_int::from(port);
            match listen {
                IpAddr::V4(v4) if v4.is_unspecified() => s.ipv6port = c_int::from(port),
                IpAddr::V4(v4) => {
                    s.listenInterface = u32::from(v4).to_be();
                    s.ipv6port = 0;
                }
                IpAddr::V6(v6) => {
                    s.port = 0;
                    s.ipv6port = c_int::from(port);
                    let text = CString::new(v6.to_string())?;
                    s.listen6Interface = text.as_ptr().cast_mut();
                    listen6 = Some(text);
                }
            }
            // The web page and noVNC come over HTTP on their own port; noVNC's websocket then reaches the VNC port,
            // which takes websocket and plain VNC connections alike.
            if let Some((dir, http_port)) = &web {
                let dir = CString::new(dir.to_string_lossy().into_owned())?;
                s.httpDir = dir.as_ptr().cast_mut();
                s.httpPort = c_int::from(*http_port);
                s.http6Port = if s.ipv6port > 0 {
                    c_int::from(*http_port)
                } else {
                    0
                };
                web_dir = Some(dir);
            }
            if let Some(p) = &password {
                passwords[0] = p.as_ptr().cast_mut();
                s.authPasswdData = passwords.as_mut_ptr().cast();
                s.passwordCheck = Some(rfb::rfbCheckPasswordByList);
            }
            rfb::rfbInitServerWithPthreadsAndZRLE(screen);
            if s.listenSock < 0 && s.listen6Sock < 0 {
                rfb::rfbScreenCleanup(screen);
                bail!("could not listen on {listen} port {port}");
            }
        }
        Ok(Self {
            screen,
            state,
            fb,
            _name: name,
            _password: password,
            _passwords: passwords,
            _listen6: listen6,
            _web_dir: web_dir,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.state.width, self.state.height)
    }

    pub fn clients(&self) -> usize {
        self.state.clients
    }

    /// The framebuffer, for capture to write into; call [`Server::frame_written`] afterwards.
    pub fn frame_mut(&mut self) -> &mut Vec<u8> {
        &mut self.fb
    }

    /// Point the screen at the framebuffer again if writing it moved it, and send what changed.
    pub fn frame_written(&mut self, rects: &[DirtyRect]) {
        let (w, h) = self.size();
        if unsafe { (*self.screen).frameBuffer } != self.fb.as_mut_ptr().cast() {
            let fb = std::mem::take(&mut self.fb);
            self.resize(w, h, fb);
            return;
        }
        for r in rects {
            unsafe {
                rfb::rfbMarkRectAsModified(
                    self.screen,
                    c_int::from(r.x),
                    c_int::from(r.y),
                    c_int::from(r.x + r.width),
                    c_int::from(r.y + r.height),
                );
            }
        }
    }

    /// Replace the framebuffer with one of another size; clients that can resize are told.
    pub fn resize(&mut self, width: u32, height: u32, frame: Vec<u8>) {
        self.fb = frame;
        self.state.width = width;
        self.state.height = height;
        unsafe {
            rfb::rfbNewFramebuffer(
                self.screen,
                self.fb.as_mut_ptr().cast(),
                width as c_int,
                height as c_int,
                8,
                3,
                4,
            );
            set_bgrx(&mut *self.screen);
            rfb::rfbMarkRectAsModified(self.screen, 0, 0, width as c_int, height as c_int);
        }
    }

    /// Show `argb` (ARGB8888, premultiplied) as the cursor, with its hotspot at `hot`; empty hides it. Viewers that
    /// draw cursors themselves get it as a cursor shape, and LibVNCServer draws it into the frame for the rest.
    pub fn set_cursor(&mut self, width: u32, height: u32, hot: (i32, i32), argb: &[u32]) {
        let n = (width * height) as usize;
        if argb.is_empty() || width == 0 || height == 0 || argb.len() < n {
            unsafe { rfb::rfbSetCursor(self.screen, ptr::null_mut()) };
            return;
        }
        // LibVNCServer frees what it is handed (the cleanup flags), so it is all malloc's
        unsafe {
            let rich = libc::malloc(n * 4).cast::<u8>();
            let alpha = libc::malloc(n).cast::<u8>();
            let cursor =
                libc::calloc(1, std::mem::size_of::<rfb::rfbCursor>()).cast::<rfb::rfbCursor>();
            if rich.is_null() || alpha.is_null() || cursor.is_null() {
                libc::free(rich.cast());
                libc::free(alpha.cast());
                libc::free(cursor.cast());
                return;
            }
            for (i, &px) in argb[..n].iter().enumerate() {
                // little-endian ARGB is B, G, R, A in memory: the server's BGRX with the alpha byte unused
                std::ptr::copy_nonoverlapping(px.to_le_bytes().as_ptr(), rich.add(i * 4), 4);
                *alpha.add(i) = (px >> 24) as u8;
            }
            let c = &mut *cursor;
            c.cleanup = 1;
            c.cleanupSource = 1;
            c.cleanupMask = 1;
            c.cleanupRichSource = 1;
            c.width = width as u16;
            c.height = height as u16;
            c.xhot = hot.0.clamp(0, width as i32 - 1) as u16;
            c.yhot = hot.1.clamp(0, height as i32 - 1) as u16;
            c.richSource = rich;
            c.alphaSource = alpha;
            c.alphaPreMultiplied = 1;
            c.mask = rfb::rfbMakeMaskFromAlphaSource(width as c_int, height as c_int, alpha).cast();
            rfb::rfbSetCursor(self.screen, cursor);
        }
    }

    /// Move the cursor for every viewer, when it moved on the machine itself rather than by a viewer's pointer.
    pub fn move_cursor(&mut self, x: i32, y: i32) {
        unsafe {
            let s = &mut *self.screen;
            if s.cursorX == x && s.cursorY == y {
                return;
            }
            s.cursorX = x;
            s.cursorY = y;
            let it = rfb::rfbGetClientIterator(self.screen);
            loop {
                let cl = rfb::rfbClientIteratorNext(it);
                if cl.is_null() {
                    break;
                }
                if (*cl).enableCursorPosUpdates != 0 {
                    (*cl).cursorWasMoved = 1;
                }
            }
            rfb::rfbReleaseClientIterator(it);
        }
    }

    /// Serve the network for up to `usec` microseconds: accept clients, read their input (the
    /// handler runs here), and send the updates they asked for.
    pub fn process(&mut self, usec: i64) {
        unsafe {
            rfb::rfbProcessEvents(self.screen, usec as _);
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        unsafe {
            rfb::rfbShutdownServer(self.screen, 1);
            rfb::rfbScreenCleanup(self.screen);
        }
    }
}

/// LibVNCServer's three sharing flags, TightVNC's AlwaysShared, NeverShared and (inverted) DisconnectClients.
#[derive(Debug, PartialEq)]
struct SharingFlags {
    always_shared: bool,
    never_shared: bool,
    dont_disconnect: bool,
}

fn sharing_flags(sharing: Sharing) -> SharingFlags {
    let (always_shared, never_shared, dont_disconnect) = match sharing {
        Sharing::Client => (false, false, false),
        Sharing::ClientRefuse => (false, false, true),
        Sharing::Shared => (true, false, false),
        Sharing::Takeover => (false, true, false),
        Sharing::Single => (false, true, true),
    };
    SharingFlags {
        always_shared,
        never_shared,
        dont_disconnect,
    }
}

/// Pixels as capture writes them: 32 bits, blue in the low byte (BGRX in memory).
fn set_bgrx(s: &mut rfb::_rfbScreenInfo) {
    s.serverFormat.redShift = 16;
    s.serverFormat.greenShift = 8;
    s.serverFormat.blueShift = 0;
}

unsafe fn state(cl: rfb::rfbClientPtr) -> &'static mut State {
    &mut *((*(*cl).screen).screenData.cast::<State>())
}

unsafe fn host(cl: rfb::rfbClientPtr) -> String {
    let h = (*cl).host;
    if h.is_null() {
        String::from("?")
    } else {
        std::ffi::CStr::from_ptr(h).to_string_lossy().into_owned()
    }
}

unsafe extern "C" fn on_pointer(mask: c_int, x: c_int, y: c_int, cl: rfb::rfbClientPtr) {
    // keeps the cursor position LibVNCServer draws and sends to the other viewers
    rfb::rfbDefaultPtrAddEvent(mask, x, y, cl);
    let st = state(cl);
    let (w, h) = (st.width, st.height);
    st.handler
        .pointer(mask as u8, x.max(0) as u16, y.max(0) as u16, w, h);
}

unsafe extern "C" fn on_key(down: rfb::rfbBool, keysym: rfb::rfbKeySym, cl: rfb::rfbClientPtr) {
    state(cl).handler.key(down != 0, keysym);
}

unsafe extern "C" fn on_new_client(cl: rfb::rfbClientPtr) -> rfb::rfbNewClientAction {
    (*cl).clientGoneHook = Some(on_client_gone);
    let st = state(cl);
    st.clients += 1;
    st.handler.client_connected(&host(cl));
    rfb::rfbNewClientAction_RFB_CLIENT_ACCEPT
}

unsafe extern "C" fn on_client_gone(cl: rfb::rfbClientPtr) {
    let st = state(cl);
    st.clients = st.clients.saturating_sub(1);
    st.handler.client_gone(&host(cl));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each mode is one of TightVNC's settings: (AlwaysShared, NeverShared, DisconnectClients).
    #[test]
    fn modes_are_tightvncs_settings() {
        let tightvnc = |always, never, disconnect: bool| SharingFlags {
            always_shared: always,
            never_shared: never,
            dont_disconnect: !disconnect,
        };
        assert_eq!(sharing_flags(Sharing::Client), tightvnc(false, false, true));
        assert_eq!(
            sharing_flags(Sharing::ClientRefuse),
            tightvnc(false, false, false)
        );
        assert_eq!(sharing_flags(Sharing::Shared), tightvnc(true, false, true));
        assert_eq!(
            sharing_flags(Sharing::Takeover),
            tightvnc(false, true, true)
        );
        assert_eq!(sharing_flags(Sharing::Single), tightvnc(false, true, false));
    }
}
