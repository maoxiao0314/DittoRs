//! XFixes ownership notifications and ICCCM selection transfers on a single X connection.
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    os::unix::net::UnixStream,
    sync::mpsc::{self, Receiver, Sender},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use clip_platform::{Desktop, Error, Result};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use x11rb::{
    NONE,
    connection::Connection,
    errors::ReplyOrIdError,
    protocol::{
        Event,
        xfixes::{ConnectionExt as _, SelectionEventMask},
        xproto::*,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};
use zeroize::Zeroizing;

use crate::{Linux, MIMES, Offer, Payload, SECRET, Sink, native, public_hint};

#[cfg(test)]
mod tests;

const CHUNK: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);
type XResult<T> = std::result::Result<T, ReplyOrIdError>;
type WriteRequest = (Payload, u32, Sender<Result<u32>>);

pub(crate) struct Session {
    writes: Sender<WriteRequest>,
    wake: UnixStream,
    thread: Option<JoinHandle<()>>,
}

impl Session {
    pub(crate) fn start(sink: Sink) -> Result<Self> {
        let (writes, jobs) = mpsc::channel();
        let (wake, reader) = UnixStream::pair()?;
        let mut server = Server::new(sink)?;
        let thread = thread::Builder::new()
            .name("x11-selection".into())
            .spawn(move || {
                if let Err(e) = server.run(reader, jobs) {
                    server.sink.failed(e.to_string());
                }
            })?;
        Ok(Self {
            writes,
            wake,
            thread: Some(thread),
        })
    }

    pub(crate) fn publish(&self, formats: Offer, expected: u32) -> Result<u32> {
        let (tx, rx) = mpsc::channel();
        self.writes
            .send((Payload(formats), expected, tx))
            .map_err(|_| Error::Stopped)?;
        (&self.wake).write_all(&[1])?;
        rx.recv().map_err(|_| Error::Stopped)?
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.wake.shutdown(std::net::Shutdown::Write);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Download {
    window: Window,
    owner: Window,
    time: Timestamp,
    sequence: u32,
    pending: Vec<Atom>,
    formats: Offer,
    remaining: usize,
    incremental: Option<Vec<u8>>,
    deadline: Instant,
}

struct Upload {
    target: Atom,
    offset: usize,
    deadline: Instant,
}

struct Server {
    conn: RustConnection,
    sink: Sink,
    window: Window,
    clipboard: Atom,
    targets: Atom,
    incr: Atom,
    types: Vec<(&'static str, Atom)>,
    payloads: BTreeMap<Atom, Zeroizing<Vec<u8>>>,
    uploads: BTreeMap<(Window, Atom), Upload>,
    download: Option<Download>,
}

fn make_window(conn: &RustConnection, parent: Window) -> XResult<Window> {
    let id = conn.generate_id()?;
    conn.create_window(
        0,
        id,
        parent,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )?
    .check()?;
    Ok(id)
}

impl Server {
    fn new(sink: Sink) -> Result<Self> {
        let (conn, index) = x11rb::connect(None).map_err(native)?;
        conn.xfixes_query_version(2, 0)
            .map_err(native)?
            .reply()
            .map_err(native)?;
        let window = make_window(&conn, conn.setup().roots[index].root).map_err(native)?;
        let atom = |name: &str| -> XResult<Atom> {
            Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
        };
        let clipboard = atom("CLIPBOARD").map_err(native)?;
        let targets = atom("TARGETS").map_err(native)?;
        let incr = atom("INCR").map_err(native)?;
        let types = std::iter::once(SECRET)
            .chain(MIMES.iter().copied())
            .map(|name| Ok((name, atom(name)?)))
            .collect::<XResult<_>>()
            .map_err(native)?;
        conn.xfixes_select_selection_input(
            window,
            clipboard,
            SelectionEventMask::SET_SELECTION_OWNER
                | SelectionEventMask::SELECTION_WINDOW_DESTROY
                | SelectionEventMask::SELECTION_CLIENT_CLOSE,
        )
        .map_err(native)?
        .check()
        .map_err(native)?;
        Ok(Self {
            conn,
            sink,
            window,
            clipboard,
            targets,
            incr,
            types,
            payloads: BTreeMap::new(),
            uploads: BTreeMap::new(),
            download: None,
        })
    }

    fn run(&mut self, mut reader: UnixStream, jobs: Receiver<WriteRequest>) -> Result<()> {
        loop {
            while let Some(event) = self.conn.poll_for_event().map_err(native)? {
                if let Err(e) = self.event(event) {
                    self.sink.warning(e.to_string());
                    self.cancel_download();
                }
            }
            self.remove_uploads(|_, u| u.deadline <= Instant::now())
                .map_err(native)?;
            if self
                .download
                .as_ref()
                .is_some_and(|d| d.deadline <= Instant::now())
            {
                self.cancel_download();
                self.sink.ignored("selection_timeout");
            }
            self.conn.flush().map_err(native)?;
            let mut fds = [
                PollFd::new(self.conn.stream(), PollFlags::IN),
                PollFd::new(&reader, PollFlags::IN),
            ];
            let interval = Timespec {
                tv_sec: 1,
                tv_nsec: 0,
            };
            let timeout =
                (self.download.is_some() || !self.uploads.is_empty()).then_some(&interval);
            match poll(&mut fds, timeout) {
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(native(e)),
                Ok(_) => {}
            }
            if !fds[1].revents().is_empty() {
                if reader.read(&mut [0])? == 0 {
                    return Ok(());
                }
                let (formats, expected, done) = jobs.recv().map_err(|_| Error::Stopped)?;
                let _ = done.send(self.claim(formats, expected));
            }
        }
    }

    fn cancel_download(&mut self) {
        self.sink.finish();
        if let Some(old) = self.download.take() {
            let _ = self.conn.destroy_window(old.window);
        }
    }

    // A PropertyNotify fence drains pending XFixes events and supplies a server
    // timestamp. X rejects ownership claims older than a subsequent copy.
    fn write_time(&mut self) -> XResult<Timestamp> {
        self.conn.change_property8(
            PropMode::REPLACE,
            self.window,
            self.clipboard,
            AtomEnum::STRING,
            &[],
        )?;
        self.conn.flush()?;
        loop {
            let event = self.conn.wait_for_event()?;
            if let Event::PropertyNotify(e) = &event
                && e.window == self.window
                && e.atom == self.clipboard
                && e.response_type & 0x80 == 0
            {
                return Ok(e.time);
            }
            self.event(event)?;
        }
    }

    fn claim(&mut self, mut formats: Payload, expected: u32) -> Result<u32> {
        let payloads: BTreeMap<_, _> = std::mem::take(&mut formats.0)
            .into_iter()
            .filter_map(|(name, bytes)| {
                self.types
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|&(_, a)| (a, Zeroizing::new(bytes)))
            })
            .collect();
        if payloads.is_empty() {
            return Err(Error::Unsupported);
        }
        let time = self.write_time().map_err(native)?;
        if Linux::clipboard_sequence() != expected {
            return Err(Error::ClipboardChanged);
        }
        self.cancel_download();
        self.conn
            .set_selection_owner(self.window, self.clipboard, time)
            .map_err(native)?;
        if self
            .conn
            .get_selection_owner(self.clipboard)
            .map_err(native)?
            .reply()
            .map_err(native)?
            .owner
            != self.window
        {
            return Err(Error::ClipboardChanged);
        }
        self.remove_uploads(|_, _| true).map_err(native)?;
        self.payloads = payloads;
        Ok(self.sink.changed())
    }

    fn event(&mut self, event: Event) -> XResult<()> {
        match event {
            Event::XfixesSelectionNotify(e) if e.owner != self.window => {
                if self
                    .conn
                    .get_selection_owner(self.clipboard)?
                    .reply()?
                    .owner
                    != e.owner
                {
                    return Ok(());
                }
                self.cancel_download();
                self.payloads.clear();
                self.remove_uploads(|_, _| true)?;
                let sequence = self.sink.changed();
                if e.owner != NONE && self.sink.begin(crate::x11::owner_app(e.owner)) {
                    // A fresh requestor isolates late replies and INCR chunks from prior owners.
                    let window = make_window(&self.conn, self.window)?;
                    self.download = Some(Download {
                        window,
                        owner: e.owner,
                        time: e.selection_timestamp,
                        sequence,
                        pending: vec![self.targets],
                        formats: Offer::new(),
                        remaining: self.sink.limits().1,
                        incremental: None,
                        deadline: Instant::now() + TIMEOUT,
                    });
                    self.conn.convert_selection(
                        window,
                        self.clipboard,
                        self.targets,
                        self.targets,
                        e.selection_timestamp,
                    )?;
                }
            }
            Event::SelectionRequest(e)
                if e.selection == self.clipboard
                    && e.owner == self.window
                    && e.response_type & 0x80 == 0 =>
            {
                self.serve(e)?
            }
            Event::SelectionNotify(e)
                if self.download.as_ref().is_some_and(|d| {
                    d.window == e.requestor
                        && d.pending.last() == Some(&e.target)
                        && e.selection == self.clipboard
                        && d.incremental.is_none()
                }) =>
            {
                self.read(e.property)?
            }
            Event::PropertyNotify(e) if e.state == Property::DELETE => {
                self.send_chunk(e.window, e.atom)?
            }
            Event::PropertyNotify(e)
                if self.download.as_ref().is_some_and(|d| {
                    d.window == e.window
                        && d.pending.last() == Some(&e.atom)
                        && d.incremental.is_some()
                }) =>
            {
                self.read(e.atom)?
            }
            _ => {}
        }
        Ok(())
    }

    // INCR needs PropertyDelete events on foreign windows only during the active transfer.
    fn remove_uploads(&mut self, expired: impl Fn((Window, Atom), &Upload) -> bool) -> XResult<()> {
        let mut ended = Vec::new();
        self.uploads.retain(|&key, transfer| {
            if expired(key, transfer) {
                ended.push(key.0);
                return false;
            }
            true
        });
        ended.dedup();
        for window in ended {
            if window == self.window {
                continue;
            }
            if !self.uploads.keys().any(|&(w, _)| w == window) {
                self.conn.change_window_attributes(
                    window,
                    &ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT),
                )?;
            }
        }
        Ok(())
    }

    fn serve(&mut self, req: SelectionRequestEvent) -> XResult<()> {
        let window = req.requestor;
        let mut property = if req.property == NONE {
            req.target
        } else {
            req.property
        };
        self.remove_uploads(|key, _| key == (window, property))?;
        if req.target == self.targets {
            let targets: Vec<_> = std::iter::once(self.targets)
                .chain(self.payloads.keys().copied())
                .collect();
            self.conn.change_property32(
                PropMode::REPLACE,
                window,
                property,
                AtomEnum::ATOM,
                &targets,
            )?;
        } else if let Some(bytes) = self.payloads.get(&req.target) {
            if bytes.len() <= CHUNK {
                self.conn.change_property8(
                    PropMode::REPLACE,
                    window,
                    property,
                    req.target,
                    bytes,
                )?;
            } else if self.uploads.len() < 32 {
                self.conn.change_window_attributes(
                    window,
                    &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
                )?;
                self.uploads.insert(
                    (window, property),
                    Upload {
                        target: req.target,
                        offset: 0,
                        deadline: Instant::now() + TIMEOUT,
                    },
                );
                self.conn.change_property32(
                    PropMode::REPLACE,
                    window,
                    property,
                    self.incr,
                    &[bytes.len() as u32],
                )?;
            } else {
                property = NONE;
            }
        } else {
            property = NONE;
        }
        self.conn.send_event(
            false,
            window,
            EventMask::NO_EVENT,
            SelectionNotifyEvent {
                response_type: SELECTION_NOTIFY_EVENT,
                sequence: 0,
                time: req.time,
                requestor: window,
                selection: req.selection,
                target: req.target,
                property,
            },
        )?;
        Ok(())
    }

    fn send_chunk(&mut self, window: Window, property: Atom) -> XResult<()> {
        let Some(upload) = self.uploads.get_mut(&(window, property)) else {
            return Ok(());
        };
        let Some(bytes) = self.payloads.get(&upload.target) else {
            return Ok(());
        };
        let end = bytes.len().min(upload.offset + CHUNK);
        let chunk = &bytes[upload.offset..end];
        self.conn
            .change_property8(PropMode::REPLACE, window, property, upload.target, chunk)?;
        upload.offset = end;
        upload.deadline = Instant::now() + TIMEOUT;
        if chunk.is_empty() {
            self.remove_uploads(|key, _| key == (window, property))?;
        }
        Ok(())
    }

    fn read(&mut self, property: Atom) -> XResult<()> {
        let Some(d) = self.download.as_mut() else {
            return Ok(());
        };
        let Some(target) = d.pending.pop() else {
            return Ok(());
        };
        let name = self
            .types
            .iter()
            .find(|(_, a)| *a == target)
            .map(|&(n, _)| n);
        let limit = match name {
            None => 16 * 1024,
            Some(SECRET) => 256,
            _ => self.sink.limits().0.min(d.remaining),
        };
        let max = limit.saturating_sub(d.incremental.as_ref().map_or(0, Vec::len));
        let reply = if property == target {
            Some(
                self.conn
                    .get_property(
                        true,
                        d.window,
                        property,
                        AtomEnum::ANY,
                        0,
                        max.div_ceil(4) as u32,
                    )?
                    .reply()?,
            )
        } else {
            None
        };
        if let Some(mut r) = reply.filter(|r| r.bytes_after == 0 && r.value.len() <= max) {
            if r.type_ == self.incr && d.incremental.is_none() && name.is_some() {
                if r.format != 32 || r.value.len() != 4 || name == Some(SECRET) {
                    self.sink.ignored("unreadable_selection");
                    self.cancel_download();
                    return Ok(());
                }
                d.incremental = Some(Vec::new());
                d.pending.push(target);
                return Ok(());
            }
            if target == self.targets && r.type_ == u32::from(AtomEnum::ATOM) {
                if let Some(values) = r.value32() {
                    let offered: Vec<_> = values.collect();
                    d.pending.extend(
                        self.types
                            .iter()
                            .rev()
                            .filter_map(|&(_, atom)| offered.contains(&atom).then_some(atom)),
                    );
                }
            } else if let Some(name) = name {
                if r.format != 8 || r.type_ == self.incr || r.type_ == NONE {
                    self.sink.ignored("unreadable_selection");
                    self.cancel_download();
                    return Ok(());
                }
                if let Some(mut bytes) = d.incremental.take() {
                    if !r.value.is_empty() {
                        bytes.append(&mut r.value);
                        d.incremental = Some(bytes);
                        d.pending.push(target);
                        return Ok(());
                    }
                    r.value = bytes;
                }
                if name == SECRET {
                    if !public_hint(&r.value) {
                        self.sink.ignored("privacy_marker");
                        self.cancel_download();
                        return Ok(());
                    }
                } else if !r.value.is_empty() {
                    d.remaining -= r.value.len();
                    d.formats.insert(name.to_owned(), r.value);
                    if plain(name) {
                        d.pending
                            .retain(|a| !self.types.iter().any(|(n, id)| id == a && plain(n)));
                    }
                }
            }
        } else if name == Some(SECRET) || d.incremental.is_some() {
            self.sink.ignored("unreadable_selection");
            self.cancel_download();
            return Ok(());
        } else if property != NONE {
            self.sink.ignored("size_limit");
        }
        if let Some(&next) = d.pending.last() {
            self.conn
                .convert_selection(d.window, self.clipboard, next, next, d.time)?;
        } else {
            if !d.formats.is_empty()
                && self.sink.enabled()
                && self
                    .conn
                    .get_selection_owner(self.clipboard)?
                    .reply()?
                    .owner
                    == d.owner
            {
                self.sink
                    .receive(d.sequence, std::mem::take(&mut d.formats));
            }
            self.cancel_download();
        }
        Ok(())
    }
}

fn plain(name: &str) -> bool {
    name == "UTF8_STRING" || name.starts_with("text/plain")
}
