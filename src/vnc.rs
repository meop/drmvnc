//! The VNC server: LibVNCServer, driven from this thread with `rfbProcessEvents`, so input
//! callbacks and framebuffer writes never race.

use std::ffi::{c_char, c_int, c_void, CString};
use std::net::IpAddr;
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

pub struct Server {
    screen: rfb::rfbScreenInfoPtr,
    state: Box<State>,
    fb: Vec<u8>,
    // Kept alive for as long as the screen points at them.
    _name: CString,
    _password: Option<CString>,
    _passwords: Box<[*mut c_char; 2]>,
    _listen6: Option<CString>,
}

impl Server {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        width: u32,
        height: u32,
        frame: Vec<u8>,
        listen: IpAddr,
        port: u16,
        password: Option<&str>,
        sharing: Sharing,
        handler: Box<dyn Handler>,
    ) -> Result<Self> {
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
        let mut fb = frame;
        unsafe {
            let s = &mut *screen;
            s.frameBuffer = fb.as_mut_ptr().cast();
            set_bgrx(s);
            s.desktopName = name.as_ptr();
            s.screenData = (&mut *state as *mut State).cast::<c_void>();
            // Whatever share flag the client sends, the server's mode decides.
            match sharing {
                Sharing::Takeover => s.neverShared = 1,
                Sharing::Shared => s.alwaysShared = 1,
                Sharing::Single => {
                    s.neverShared = 1;
                    s.dontDisconnect = 1;
                }
            }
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
