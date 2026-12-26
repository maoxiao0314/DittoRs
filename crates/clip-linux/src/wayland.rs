//! Both data-control protocols have the same selection lifecycle. Keep the
//! generated proxy types at the edge and share one bounded transfer loop.
use std::{
    collections::BTreeSet,
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use crate::daemon::{Transport, WriteRequest};
use crate::{MIMES, Offer, Payload, SECRET, Sink, native, public_hint};
use clip_platform::{Error, Result, engine::SelfWriteGuard};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{OFlags, fcntl_setfl},
    pipe::{PipeFlags, pipe_with},
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop, event_created_child,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_seat::WlSeat},
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1 as ext_device,
    ext_data_control_manager_v1::ExtDataControlManagerV1 as ExtManager,
    ext_data_control_offer_v1 as ext_offer, ext_data_control_source_v1 as ext_source,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1 as wlr_device,
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1 as WlrManager,
    zwlr_data_control_offer_v1 as wlr_offer, zwlr_data_control_source_v1 as wlr_source,
};
use zeroize::Zeroize;

const LIMIT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Protocol {
    Ext,
    Wlr,
}

clip_core::messages! {
    no_data_control => "Wayland compositor offers neither ext-data-control-v1 nor zwlr-data-control-v1. Clipboard monitoring and writing are unavailable.", "Wayland 合成器未提供 ext-data-control-v1 或 zwlr-data-control-v1，无法监听或写入剪贴板。";
    device_closed => "Wayland data-control device closed", "Wayland 剪贴板设备已关闭";
}

fn choose(ext: bool, wlr: bool) -> Result<Protocol> {
    match (ext, wlr) {
        (true, _) => Ok(Protocol::Ext),
        (false, true) => Ok(Protocol::Wlr),
        _ => Err(Error::Invalid(no_data_control())),
    }
}

fn discover() -> Result<(Connection, GlobalList, EventQueue<State>, Protocol)> {
    let conn = Connection::connect_to_env().map_err(native)?;
    let (globals, queue) = registry_queue_init(&conn).map_err(native)?;
    let protocol = globals.contents().with_list(|list| {
        let has = |name: &str| list.iter().any(|g| g.interface == name);
        if !has("wl_seat") {
            return Err(Error::Invalid("Wayland: no wl_seat"));
        }
        choose(
            has("ext_data_control_manager_v1"),
            has("zwlr_data_control_manager_v1"),
        )
    })?;
    Ok((conn, globals, queue, protocol))
}

pub(crate) fn protocol() -> Result<&'static str> {
    Ok(match discover()?.3 {
        Protocol::Ext => "ext-data-control-v1",
        Protocol::Wlr => "zwlr-data-control-v1",
    })
}

pub(super) fn start(sink: Sink) -> Result<Transport> {
    let (conn, globals, mut queue, protocol) = discover()?;
    let qh = queue.handle();
    let seat: WlSeat = globals.bind(&qh, 1..=1, ()).map_err(native)?;
    let device = match protocol {
        Protocol::Ext => {
            let manager: ExtManager = globals.bind(&qh, 1..=1, ()).map_err(native)?;
            Device::Ext(manager.get_data_device(&seat, &qh, ()), manager)
        }
        Protocol::Wlr => {
            let manager: WlrManager = globals.bind(&qh, 1..=1, ()).map_err(native)?;
            Device::Wlr(manager.get_data_device(&seat, &qh, ()), manager)
        }
    };
    let mut state = State {
        sink,
        markers: SelfWriteGuard::default(),
        initial: true,
        finished: false,
        reading: None,
        writing: Vec::new(),
    };
    // Binding sends the existing clipboard. Only listen to subsequent changes.
    queue.roundtrip(&mut state).map_err(native)?;
    if state.finished {
        return Err(Error::Unsupported);
    }
    state.initial = false;
    Transport::start("wayland-clipboard", move |reader, rx| {
        let result = state.run(conn, queue, device, reader, rx);
        state.sink.finish();
        if let Err(err) = result {
            state.sink.failed(format!("Wayland clipboard: {err}"));
        }
    })
}

enum Device {
    Ext(ext_device::ExtDataControlDeviceV1, ExtManager),
    Wlr(wlr_device::ZwlrDataControlDeviceV1, WlrManager),
}

impl Device {
    fn publish(&self, qh: &QueueHandle<State>, data: Arc<Payload>, marker: &str) {
        macro_rules! set {
            ($dev:ident, $mgr:ident) => {{
                let source = $mgr.create_data_source(qh, data.clone());
                source.offer(marker.to_owned());
                if data.0.contains_key(SECRET) {
                    source.offer(SECRET.to_owned());
                }
                for name in data.0.keys().filter(|name| *name != SECRET) {
                    source.offer(name.clone());
                }
                $dev.set_selection(Some(&source));
            }};
        }
        match self {
            Self::Ext(dev, mgr) => set!(dev, mgr),
            Self::Wlr(dev, mgr) => set!(dev, mgr),
        }
    }
}

enum Remote {
    Ext(ext_offer::ExtDataControlOfferV1),
    Wlr(wlr_offer::ZwlrDataControlOfferV1),
}

impl Drop for Remote {
    fn drop(&mut self) {
        match self {
            Self::Ext(o) => o.destroy(),
            Self::Wlr(o) => o.destroy(),
        }
    }
}

impl Remote {
    fn request(&self, mime: &str) -> Result<File> {
        let (read, write) = pipe_with(PipeFlags::CLOEXEC).map_err(native)?;
        // Only our end is nonblocking. Applications writing to the pipe need not handle EAGAIN.
        fcntl_setfl(&read, OFlags::NONBLOCK).map_err(native)?;
        match self {
            Self::Ext(o) => o.receive(mime.to_owned(), write.as_fd()),
            Self::Wlr(o) => o.receive(mime.to_owned(), write.as_fd()),
        }
        Ok(read.into())
    }
}

type Names = BTreeSet<String>;
type OfferNames = Arc<Mutex<Names>>;

struct State {
    sink: Sink,
    markers: SelfWriteGuard,
    initial: bool,
    finished: bool,
    reading: Option<Reader>,
    writing: Vec<Writer>,
}

delegate_noop!(State: ignore WlSeat);
delegate_noop!(State: ignore ExtManager);
delegate_noop!(State: ignore WlrManager);
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

macro_rules! dispatch {
    ($kind:ident, $device:ident, $d:ident, $offer:ident, $o:ident, $source:ident, $s:ident) => {
        impl Dispatch<$device::$d, ()> for State {
            event_created_child!(State, $device::$d, [
                $device::EVT_DATA_OFFER_OPCODE => ($offer::$o, OfferNames::default())
            ]);

            fn event(
                state: &mut Self, proxy: &$device::$d, event: $device::Event,
                _: &(), _: &Connection, _: &QueueHandle<Self>,
            ) {
                match event {
                    $device::Event::DataOffer { .. } => {}
                    $device::Event::PrimarySelection { id: Some(offer) } => offer.destroy(),
                    $device::Event::Selection { id } => {
                        let pair = id.map(|offer| {
                            let names = offer
                                .data::<OfferNames>()
                                .map(|n| {
                                    std::mem::take(
                                        &mut *n.lock().unwrap_or_else(|e| e.into_inner()),
                                    )
                                })
                                .unwrap_or_default();
                            (Remote::$kind(offer), names)
                        });
                        state.selection(pair);
                    }
                    $device::Event::Finished => {
                        proxy.destroy();
                        state.finished = true;
                    }
                    _ => {}
                }
            }
        }

        impl Dispatch<$offer::$o, OfferNames> for State {
            fn event(
                state: &mut Self, _: &$offer::$o, event: $offer::Event,
                names: &OfferNames, _: &Connection, _: &QueueHandle<Self>,
            ) {
                if let $offer::Event::Offer { mime_type } = event
                    && (mime_type == SECRET
                        || state.markers.matches(Duration::ZERO, 0, Some(&mime_type))
                        || MIMES.contains(&mime_type.as_str()))
                {
                    names
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(mime_type);
                }
            }
        }

        impl Dispatch<$source::$s, Arc<Payload>> for State {
            fn event(
                state: &mut Self, proxy: &$source::$s, event: $source::Event,
                data: &Arc<Payload>, _: &Connection, _: &QueueHandle<Self>,
            ) {
                match event {
                    $source::Event::Cancelled => {
                        if data.0.contains_key(SECRET) {
                            state.writing.retain(|w| !Arc::ptr_eq(&w.data, data));
                        }
                        proxy.destroy();
                    }
                    $source::Event::Send { mime_type, fd } => state.send(data, mime_type, fd),
                    _ => {}
                }
            }
        }
    };
}
dispatch!(
    Ext,
    ext_device,
    ExtDataControlDeviceV1,
    ext_offer,
    ExtDataControlOfferV1,
    ext_source,
    ExtDataControlSourceV1
);
dispatch!(
    Wlr,
    wlr_device,
    ZwlrDataControlDeviceV1,
    wlr_offer,
    ZwlrDataControlOfferV1,
    wlr_source,
    ZwlrDataControlSourceV1
);

fn plan(names: &Names) -> Vec<&'static str> {
    // Request privacy hint first, then essential formats (files/images) before text/HTML
    // so a large HTML offer cannot starve an image out of the total byte budget.
    const ORDER: &[&str] = &[
        SECRET,
        "text/uri-list",
        "image/png",
        "text/plain;charset=utf-8",
        "UTF8_STRING",
        "text/plain",
        "text/html",
    ];
    let mut plain = false;
    ORDER
        .iter()
        .copied()
        .filter(|name| {
            if !names.contains(*name) {
                return false;
            }
            if name.starts_with("text/plain") || *name == "UTF8_STRING" {
                return !std::mem::replace(&mut plain, true);
            }
            true
        })
        .collect()
}

struct Reader {
    offer: Remote,
    seq: u32,
    deadline: Instant,
    file: File,
    mime: &'static str,
    pending: std::vec::IntoIter<&'static str>,
    bytes: Vec<u8>,
    data: Offer,
    per: usize,
    remaining: usize,
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.bytes.zeroize();
        for bytes in self.data.values_mut() {
            bytes.zeroize();
        }
    }
}

impl Reader {
    fn start(
        offer: Remote,
        seq: u32,
        names: &Names,
        (per, remaining): (usize, usize),
    ) -> Result<Option<Self>> {
        let mut pending = plan(names).into_iter();
        let Some(mime) = pending.next() else {
            return Ok(None);
        };
        Ok(Some(Self {
            file: offer.request(mime)?,
            offer,
            seq,
            deadline: Instant::now() + LIMIT,
            mime,
            pending,
            bytes: Vec::new(),
            data: Offer::new(),
            per,
            remaining,
        }))
    }

    // Drain until WouldBlock or EOF so multi-MiB transfers do not bounce through
    // poll() every 16 KiB. Return true while a transfer is still pending.
    fn advance(&mut self, sink: &mut Sink) -> Result<bool> {
        let mut buf = [0; 64 * 1024];
        loop {
            if !sink.enabled() {
                return Ok(false);
            }
            if Instant::now() >= self.deadline {
                return Err(Error::Invalid("Wayland selection transfer timed out"));
            }
            let n = match self.file.read(&mut buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(true),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if n != 0 {
                let limit = if self.mime == SECRET {
                    64
                } else {
                    self.per.min(self.remaining)
                };
                if self.bytes.len() + n > limit {
                    if self.mime == SECRET && !sink.respect_markers() {
                        // Privacy markers disabled: skip oversized hint and continue reading.
                        self.bytes.clear();
                    } else if self.mime == SECRET {
                        sink.ignored("privacy_marker");
                        return Ok(false);
                    } else {
                        // Skip only the oversized format; preserve already-captured formats.
                        self.bytes.clear();
                    }
                    if let Some(mime) = self.pending.next() {
                        self.mime = mime;
                        self.file = self.offer.request(mime)?;
                        return Ok(true);
                    }
                    if !self.data.is_empty() {
                        sink.receive(self.seq, std::mem::take(&mut self.data));
                    } else {
                        sink.ignored("size_limit");
                    }
                    return Ok(false);
                }
                self.bytes.extend_from_slice(&buf[..n]);
                continue;
            }
            let bytes = std::mem::take(&mut self.bytes);
            if self.mime == SECRET {
                if sink.respect_markers() && !public_hint(&bytes) {
                    sink.ignored("privacy_marker");
                    return Ok(false);
                }
            } else if !bytes.is_empty() {
                self.remaining -= bytes.len();
                self.data.insert(self.mime.into(), bytes);
            }
            if let Some(mime) = self.pending.next() {
                self.mime = mime;
                self.file = self.offer.request(mime)?;
                return Ok(true);
            }
            if !self.data.is_empty() {
                sink.receive(self.seq, std::mem::take(&mut self.data));
            }
            return Ok(false);
        }
    }
}

struct Writer {
    file: File,
    data: Arc<Payload>,
    mime: String,
    offset: usize,
    deadline: Instant,
}
impl Writer {
    fn advance(&mut self) -> bool {
        let Some(bytes) = self.data.0.get(&self.mime) else {
            return false;
        };
        loop {
            if Instant::now() >= self.deadline {
                return false;
            }
            match self.file.write(&bytes[self.offset..]) {
                Ok(0) => return false,
                Ok(n) => {
                    self.offset += n;
                    if self.offset >= bytes.len() {
                        return false;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return err.kind() == io::ErrorKind::WouldBlock,
            }
        }
    }
}

impl State {
    fn selection(&mut self, offer: Option<(Remote, Names)>) {
        if self.reading.take().is_some() {
            self.sink.finish();
        }
        let Some((offer, names)) = offer else {
            return;
        };
        if self.initial {
            return;
        }
        if self.markers.consume_token(|marker| names.contains(marker)) {
            return;
        }
        let seq = self.sink.changed();
        if self.sink.begin(seq, String::new()) {
            self.update_reader(Reader::start(offer, seq, &names, self.sink.limits()));
        }
    }

    fn update_reader(&mut self, result: Result<Option<Reader>>) {
        self.reading = result.unwrap_or_else(|err| {
            self.sink.warning(err.to_string());
            None
        });
        if self.reading.is_none() {
            self.sink.finish();
        }
    }

    fn send(&mut self, data: &Arc<Payload>, mime: String, fd: OwnedFd) {
        if self.writing.len() < 16
            && data.0.contains_key(&mime)
            && fcntl_setfl(&fd, OFlags::NONBLOCK).is_ok()
        {
            self.writing.push(Writer {
                file: fd.into(),
                mime,
                data: data.clone(),
                offset: 0,
                deadline: Instant::now() + LIMIT,
            });
        }
    }

    fn run(
        &mut self,
        conn: Connection,
        mut queue: EventQueue<Self>,
        device: Device,
        mut reader: UnixStream,
        rx: mpsc::Receiver<WriteRequest>,
    ) -> Result<()> {
        loop {
            queue.dispatch_pending(self).map_err(native)?;
            if self.finished {
                return Err(Error::Invalid(device_closed()));
            }
            if let Some(mut r) = self.reading.take() {
                let pending = r.advance(&mut self.sink);
                self.update_reader(pending.map(|pending| pending.then_some(r)));
            }
            self.writing.retain_mut(Writer::advance);
            conn.flush().map_err(native)?;
            let Some(guard) = queue.prepare_read() else {
                continue;
            };
            let mut fds = vec![
                PollFd::new(&conn, PollFlags::IN),
                PollFd::new(&reader, PollFlags::IN),
            ];
            if let Some(r) = &self.reading {
                fds.push(PollFd::new(&r.file, PollFlags::IN));
            }
            fds.extend(
                self.writing
                    .iter()
                    .map(|w| PollFd::new(&w.file, PollFlags::OUT)),
            );
            let deadline = self
                .reading
                .iter()
                .map(|r| r.deadline)
                .chain(self.writing.iter().map(|w| w.deadline))
                .min();
            let timeout = deadline
                .and_then(|t| Timespec::try_from(t.saturating_duration_since(Instant::now())).ok());
            match poll(&mut fds, timeout.as_ref()) {
                Err(rustix::io::Errno::INTR) => continue,
                res => res.map_err(native)?,
            };
            if !fds[0].revents().is_empty() {
                guard.read().map_err(native)?;
                continue;
            }
            drop(guard);
            if !fds[1].revents().is_empty() {
                loop {
                    match reader.read(&mut [0]) {
                        Ok(0) => return Ok(()),
                        Ok(_) => break,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) => return Err(e.into()),
                    }
                }
                // Drain any pending compositor selection events before claiming publication.
                queue.roundtrip(self).map_err(native)?;
                if self.finished {
                    return Err(Error::Invalid(device_closed()));
                }
                let (formats, publication, reply) = rx.recv().map_err(|_| Error::Stopped)?;
                let expected = match publication.claim() {
                    Ok(sequence) => sequence,
                    Err(error) => {
                        let _ = reply.send(Err(error));
                        continue;
                    }
                };
                self.reading = None;
                let marker = format!(
                    "application/x-dittors-owner-{}-{}-{expected}",
                    std::process::id(),
                    conn.as_fd().as_raw_fd()
                );
                device.publish(&queue.handle(), Arc::new(formats), &marker);
                self.markers.record(Duration::ZERO, expected, Some(marker));
                conn.flush().map_err(native)?;
                let _ = reply.send(Ok(self.sink.written()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Linux;
    use clip_platform::Desktop;

    #[test]
    fn ext_preferred_wlr_fallback_and_absence_is_diagnostic() {
        assert_eq!(choose(true, true).ok(), Some(Protocol::Ext));
        assert_eq!(choose(true, false).ok(), Some(Protocol::Ext));
        assert_eq!(choose(false, true).ok(), Some(Protocol::Wlr));
        let err = choose(false, false).unwrap_err().to_string();
        assert!(err.contains("ext-data-control-v1") && err.contains("zwlr-data-control-v1"));
    }

    #[test]
    fn offer_checks_privacy_before_supported_formats_and_deduplicates_plain_text() {
        let names = Names::from_iter(
            [
                SECRET,
                "text/html",
                "text/plain;charset=utf-8",
                "UTF8_STRING",
                "image/png",
                "not/allowed",
            ]
            .map(String::from),
        );
        let order = plan(&names);
        assert_eq!(order.first(), Some(&SECRET));
        assert!(order.contains(&"image/png") && order.contains(&"text/html"));
        assert_eq!(order.len(), 4);
        assert!(!public_hint(b"secret"));
        assert!(!public_hint(b"secret\0"));
        assert!(!public_hint(b""));
        assert!(plan(&Names::from(["application/x-unknown".into()])).is_empty());
    }

    #[test]
    fn slow_reader_does_not_block_send_or_truncate_data() {
        let (read, write) = pipe_with(PipeFlags::NONBLOCK).unwrap();
        let mime = "text/plain".to_string();
        let bytes = vec![42; 1 << 20];
        let mut writer = Writer {
            file: write.into(),
            data: Arc::new(Payload(Offer::from([(mime.clone(), bytes.clone())]))),
            offset: 0,
            mime,
            deadline: Instant::now() + LIMIT,
        };
        let mut reader = File::from(read);
        let mut received = Vec::new();
        loop {
            let pending = writer.advance();
            let _ = reader.read_to_end(&mut received);
            if !pending {
                break;
            }
        }
        assert_eq!(received, bytes);
    }

    #[test]
    #[ignore = "requires a disposable Wayland compositor with data-control"]
    fn isolated_wayland_multiformat_secret_and_self_suppression() {
        assert_eq!(std::env::var("DITTORS_TEST_WAYLAND").as_deref(), Ok("1"));
        let (sink, own) = crate::test_sink();
        let source = start(sink).unwrap();
        let (sink, target) = crate::test_sink();
        let _listener = start(sink).unwrap();
        let mut formats = Offer::from([
            ("text/plain;charset=utf-8".into(), b"synthetic".to_vec()),
            ("text/html".into(), b"<p>synthetic</p>".to_vec()),
            ("image/png".into(), vec![42; 1024 * 1024]),
        ]);
        let stale = Linux::clipboard_sequence();
        source.publish(formats.clone(), stale).unwrap();
        assert_eq!(target.recv_timeout(LIMIT).unwrap(), formats);
        assert!(matches!(
            source.publish(formats.clone(), stale),
            Err(Error::ClipboardChanged)
        ));
        assert!(own.try_recv().is_err());
        formats.insert(SECRET.into(), b"secret".to_vec());
        source
            .publish(formats, Linux::clipboard_sequence())
            .unwrap();
        assert!(matches!(
            target.recv_timeout(Duration::from_millis(250)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        assert!(own.try_recv().is_err());
    }
}
