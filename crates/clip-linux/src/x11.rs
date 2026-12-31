mod keys;
mod popup;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{fs, io::Read, os::unix::net::UnixStream, sync::OnceLock, time::Instant};

use clip_platform::{
    Foreground, Placement, Result,
    geometry::{self, Point},
};
use x11rb::{
    CURRENT_TIME, NONE, connection::Connection, errors::ReplyError, protocol::xproto::*,
    rust_connection::RustConnection,
};

use crate::native;
pub(crate) use keys::{Hotkeys, send};
pub use popup::Popup;

pub(super) enum Ready {
    Events,
    Request,
    Closed,
}

// Keep the X connection and its command queue on one thread. In-flight
// transfers need periodic expiry checks, otherwise both can sleep indefinitely.
pub(super) fn wait(conn: &RustConnection, mut wake: &UnixStream, expiring: bool) -> Result<Ready> {
    let mut fds = [
        PollFd::new(conn.stream(), PollFlags::IN),
        PollFd::new(&wake, PollFlags::IN),
    ];
    let interval = Timespec {
        tv_sec: 1,
        tv_nsec: 0,
    };
    match poll(&mut fds, expiring.then_some(&interval)) {
        Err(rustix::io::Errno::INTR) => Ok(Ready::Events),
        Err(e) => Err(native(e)),
        Ok(_) if fds[1].revents().is_empty() => Ok(Ready::Events),
        Ok(_) => loop {
            match wake.read(&mut [0]) {
                Ok(0) => return Ok(Ready::Closed),
                Ok(_) => return Ok(Ready::Request),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        },
    }
}

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_ACTIVE_WINDOW,
        _NET_WM_PID,
        _NET_CURRENT_DESKTOP,
        _NET_WORKAREA,
        _NET_WM_WINDOW_OPACITY,
        WM_CLIENT_LEADER,
    }
}

type XResult<T> = std::result::Result<T, ReplyError>;

struct Display {
    conn: RustConnection,
    root: Window,
    atoms: Atoms,
}

fn display() -> Result<&'static Display> {
    static DISPLAY: OnceLock<Result<Display>> = OnceLock::new();
    DISPLAY
        .get_or_init(|| {
            let (conn, index) = x11rb::connect(None).map_err(native)?;
            let root = conn.setup().roots[index].root;
            let atoms = Atoms::new(&conn).map_err(native)?.reply().map_err(native)?;
            Ok(Display { conn, root, atoms })
        })
        .as_ref()
        .map_err(native)
}

pub(super) fn check_display() -> Result<()> {
    display().map(|_| ())
}

pub(super) fn protocol() -> Result<&'static str> {
    use x11rb::protocol::xfixes::ConnectionExt as _;
    // A headless X server can reset between probes when the last client disconnects.
    display()?
        .conn
        .xfixes_query_version(2, 0)
        .map_err(native)?
        .reply()
        .map_err(native)?;
    Ok("XFixes")
}

pub(super) fn owner_app(window: Window) -> String {
    let Ok(d) = display() else {
        return String::new();
    };
    let pid = d.pid(window).unwrap_or_default();
    let direct = d.app(window, pid);
    if !direct.is_empty() {
        return direct;
    }
    // Hidden selection windows often have no name of their own. Follow only
    // one explicit link within the same X client's resource-ID range.
    let Ok(Some(leader)) = d.property(window, d.atoms.WM_CLIENT_LEADER, AtomEnum::WINDOW) else {
        return direct;
    };
    if leader == NONE
        || leader == window
        || leader == d.root
        || (leader ^ window) & !d.conn.setup().resource_id_mask != 0
    {
        return direct;
    }
    let leader_pid = d.pid(leader).unwrap_or_default();
    if pid != 0 && leader_pid != 0 && pid != leader_pid {
        return direct;
    }
    d.app(leader, leader_pid)
}

pub(super) fn xtest_available() -> bool {
    use x11rb::protocol::xtest::ConnectionExt as _;
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        display().is_ok_and(|d| {
            d.conn
                .xtest_get_version(2, 2)
                .is_ok_and(|v| v.reply().is_ok())
        })
    })
}

impl Display {
    fn pointer(&self) -> XResult<Point> {
        let p = self.conn.query_pointer(self.root)?.reply()?;
        Ok(Point {
            x: p.root_x.into(),
            y: p.root_y.into(),
        })
    }

    fn property(&self, window: Window, property: Atom, kind: AtomEnum) -> XResult<Option<u32>> {
        Ok(self
            .conn
            .get_property(false, window, property, kind, 0, 1)?
            .reply()?
            .value32()
            .and_then(|mut words| words.next()))
    }

    fn pid(&self, window: Window) -> XResult<u32> {
        Ok(self
            .property(window, self.atoms._NET_WM_PID, AtomEnum::CARDINAL)?
            .unwrap_or(0))
    }

    fn app(&self, window: Window, pid: u32) -> String {
        if pid != 0
            && let Ok(name) = fs::read_to_string(format!("/proc/{pid}/comm"))
            && !name.trim_end().is_empty()
        {
            return name.trim_end().to_owned();
        }
        let class = self
            .conn
            .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
            .ok()
            .and_then(|cookie| cookie.reply().ok());
        class
            .filter(|p| p.format == 8 && p.bytes_after == 0)
            .and_then(|p| {
                p.value
                    .rsplit(|&byte| byte == 0)
                    .map(String::from_utf8_lossy)
                    .find(|name| !name.trim().is_empty())
                    .map(|name| name.trim().to_owned())
            })
            .unwrap_or_default()
    }

    fn focus(&self) -> XResult<Window> {
        Ok(self.conn.get_input_focus()?.reply()?.focus)
    }

    fn active(&self) -> XResult<Option<Window>> {
        Ok(self
            .property(self.root, self.atoms._NET_ACTIVE_WINDOW, AtomEnum::WINDOW)?
            .filter(|&w| w != NONE))
    }

    fn activate(&self, window: Window, focus: Window) -> XResult<()> {
        if self.active()?.is_some() {
            let request = ClientMessageEvent::new(
                32,
                window,
                self.atoms._NET_ACTIVE_WINDOW,
                [2, CURRENT_TIME, NONE, 0, 0],
            );
            self.conn
                .send_event(
                    false,
                    self.root,
                    EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                    request,
                )?
                .check()?;
        } else {
            // Bare X servers (including Xvfb) have no EWMH window manager.
            self.conn
                .set_input_focus(InputFocus::PARENT, focus, CURRENT_TIME)?
                .check()?;
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct Target {
    window: Window,
    focus: Window,
    pid: u32,
    app: String,
    captured_at: Instant,
    anchor: Point,
}

impl Foreground for Target {
    fn snapshot() -> Result<Self> {
        let mut target = Self::detached();
        if crate::is_wayland() {
            return Ok(target);
        }
        let d = display()?;
        let focus = d.focus().map_err(native)?;
        let window = d.active().map_err(native)?.unwrap_or(focus);
        if window > 1 && window != d.root {
            target.window = window;
            target.focus = focus;
            target.pid = d.pid(window).map_err(native)?;
            target.app = d.app(window, target.pid);
        }
        Ok(target)
    }

    fn detached() -> Self {
        Self {
            captured_at: Instant::now(),
            window: NONE,
            focus: NONE,
            pid: 0,
            app: String::new(),
            anchor: if crate::is_wayland() {
                Point::default()
            } else {
                display()
                    .ok()
                    .and_then(|d| d.pointer().ok())
                    .unwrap_or_default()
            },
        }
    }

    fn captured_at(&self) -> Instant {
        self.captured_at
    }
    fn window_identity(&self) -> [u64; 3] {
        [self.window.into(), self.focus.into(), self.pid.into()]
    }
    fn pid(&self) -> u32 {
        self.pid
    }
    fn app(&self) -> &str {
        &self.app
    }
    fn placement(&self, width: i32, height: i32) -> Result<Placement> {
        if crate::is_wayland() {
            return Err(clip_platform::Error::Unsupported);
        }
        geometry::clamp(
            self.anchor,
            display()?.work(self.anchor).map_err(native)?,
            width,
            height,
        )
    }

    fn is_foreground(&self) -> bool {
        self.window != NONE
            && self.focus > 1
            && display().is_ok_and(|d| {
                self.focus != d.root
                    && d.focus().ok() == Some(self.focus)
                    && d.active()
                        .is_ok_and(|active| active.unwrap_or(self.focus) == self.window)
                    && d.pid(self.window).ok() == Some(self.pid)
            })
    }

    fn restore(&self) -> bool {
        self.window != NONE
            && self.focus > 1
            && display().is_ok_and(|d| {
                self.focus != d.root
                    && d.pid(self.window).ok() == Some(self.pid)
                    && d.activate(self.window, self.focus).is_ok()
            })
    }
}
