//! The outer transport authenticates both processes and limits the frame size.
//! No clipboard payload, path or secret may be included in protocol diagnostics.
use clip_core::model::{ClipFormat, ClipItem, FormatKind};
use clip_platform::{Error, PasteMode, PasteOutcome, Result};
#[cfg(windows)]
use std::os::windows as win_os;
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};
use zeroize::Zeroizing;

pub type Frame = Zeroizing<Vec<u8>>;
pub type Tx = mpsc::SyncSender<Frame>;

// Native owner -> GUI. A target ticket refers to an immutable native snapshot
// retained by the owner, never a PID or window handle supplied by the GUI.
pub const STATUS: u8 = 1;
pub const HOTKEY: u8 = 2;
pub const WAKE: u8 = 3;
pub const TRAY: u8 = 4;
pub const SETTINGS: u8 = 5;
pub const PLAIN: u8 = 6;
pub const QUEUE: u8 = 7;
pub const ITEM: u8 = 8;
pub const IMPORT: u8 = 9;
pub const REFRESH: u8 = 10;
pub const PAUSED: u8 = 11;
pub const LOCK: u8 = 12;
pub const STOP: u8 = 13;
pub const COPIED: u8 = 14;
pub const PASTED: u8 = 15;
pub const FAILED: u8 = 16;
pub const WARNING: u8 = 17;
pub const PAUSE_KEY: u8 = 18;
pub const INDEXED: u8 = 19;
pub const CLAIM: u8 = 20;
pub const HIDE: u8 = 21;
pub const AUTHORIZE: u8 = 22;
pub const RELEASE: u8 = 23;
pub const CONFIG: u8 = 24;
pub const PREF_FAILED: u8 = 25;
pub const PROTECTED: u8 = 26;
pub const NOTICE: u8 = 27;
pub const AVAILABLE: u8 = 28;
pub const HOTKEY_CONFLICT: u8 = 29;
// GUI -> native owner.
pub const TOGGLE_PAUSE: u8 = 32;
pub const NOTIFY: u8 = 33;
pub const BIND: u8 = 34;
pub const RELOAD: u8 = 35;
pub const BARRIER: u8 = 36;
pub const INVALIDATE: u8 = 37;
pub const DROP: u8 = 38;
pub const COPY: u8 = 39;
pub const GUARDED: u8 = 40;
pub const PASTE: u8 = 41;
pub const RETIRE: u8 = 42;
pub const RESTART: u8 = 43;
pub const READY: u8 = 44;
pub const MENU: u8 = 45;
pub const OCR: u8 = 46;
pub const MEDIA_INVALIDATE: u8 = 47;
pub const ACTIVATED: u8 = 48;
pub const CHECK_UPDATES: u8 = 49;

use crate::media::Recognition;
pub const RECOGNITION: [Recognition; 3] = [
    Recognition::Automatic,
    Recognition::Manual,
    Recognition::Copy,
];

pub const UPDATE_CHECKING: u8 = 50;
pub const UPDATE_FAILED: u8 = 51;
pub const UPDATE_CURRENT: u8 = 52;
pub const OPEN_CAPSULE: u8 = 53;
pub const REPLY: u8 = 64;

pub fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

pub fn frame(op: u8) -> Frame {
    Zeroizing::new(vec![op])
}
pub fn frame_u64(op: u8, v: u64) -> Frame {
    let mut f = frame(op);
    number(&mut f, v);
    f
}
pub fn frame_bytes(op: u8, b: &[u8]) -> Frame {
    let mut f = frame(op);
    bytes(&mut f, b);
    f
}
pub fn release_frame(release: &crate::updates::Release) -> Frame {
    let mut f = frame_bytes(AVAILABLE, release.version.as_bytes());
    bytes(&mut f, release.body.as_bytes());
    f
}

pub fn read_release(mut data: &[u8]) -> io::Result<crate::updates::Release> {
    let version = std::str::from_utf8(block(&mut data)?).map_err(|_| invalid())?;
    let notes = block(&mut data)?;
    end(data)?;
    if crate::updates::version(version).is_none() || notes.len() > crate::updates::NOTES_LIMIT {
        return Err(invalid());
    }
    Ok(crate::updates::Release::new(
        version,
        std::str::from_utf8(notes).map_err(|_| invalid())?,
    ))
}

pub fn send(tx: &Tx, f: Frame) -> Result<()> {
    tx.try_send(f).map_err(|e| match e {
        mpsc::TrySendError::Full(_) => Error::Busy,
        mpsc::TrySendError::Disconnected(_) => Error::Stopped,
    })
}
pub fn number(f: &mut Frame, v: u64) {
    f.extend_from_slice(&v.to_le_bytes());
}
/// Optional tail of RETIRE and the first CONFIG frame. Never send a search string.
pub fn bookmark(f: &mut Frame, position: Option<crate::history::Bookmark>) {
    if let Some(p) = position {
        for id in [p.group, p.selected, p.top] {
            number(f, id.unwrap_or_default() as u64);
        }
        number(f, u64::from(p.fraction.to_bits()));
    }
}

pub fn read_bookmark(mut data: &[u8]) -> io::Result<Option<crate::history::Bookmark>> {
    if data.is_empty() {
        return Ok(None);
    }
    let mut id = || -> io::Result<Option<i64>> {
        let value = i64::try_from(take(&mut data)?).map_err(|_| invalid())?;
        Ok((value != 0).then_some(value))
    };
    let [group, selected, top] = [id()?, id()?, id()?];
    let fraction = f32::from_bits(u32::try_from(take(&mut data)?).map_err(|_| invalid())?);
    end(data)?;
    if !(0.0..1.0).contains(&fraction) {
        return Err(invalid());
    }
    Ok(Some(crate::history::Bookmark {
        group,
        selected,
        top,
        fraction,
    }))
}

pub fn bytes(f: &mut Frame, b: &[u8]) {
    number(f, b.len() as u64);
    f.extend_from_slice(b);
}
pub fn byte(data: &mut &[u8]) -> io::Result<u8> {
    data.split_off_first().copied().ok_or_else(invalid)
}
pub fn take(data: &mut &[u8]) -> io::Result<u64> {
    Ok(u64::from_le_bytes(
        data.split_off(..8)
            .ok_or_else(invalid)?
            .try_into()
            .map_err(|_| invalid())?,
    ))
}
pub fn block<'a>(data: &mut &'a [u8]) -> io::Result<&'a [u8]> {
    let n = usize::try_from(take(data)?).map_err(|_| invalid())?;
    data.split_off(..n).ok_or_else(invalid)
}
pub fn string(data: &mut &[u8]) -> io::Result<String> {
    String::from_utf8(block(data)?.to_vec()).map_err(|_| invalid())
}
pub fn end(data: &[u8]) -> io::Result<()> {
    if data.is_empty() {
        Ok(())
    } else {
        Err(invalid())
    }
}

#[cfg(unix)]
pub fn path(f: &mut Frame, p: &Path) {
    use std::os::unix::ffi::OsStrExt;
    bytes(f, p.as_os_str().as_bytes());
}
#[cfg(unix)]
pub fn read_path(data: &mut &[u8]) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(block(data)?)))
}
#[cfg(windows)]
pub fn path(f: &mut Frame, p: &Path) {
    use win_os::ffi::OsStrExt;
    bytes(
        f,
        &p.as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
}
#[cfg(windows)]
pub fn read_path(data: &mut &[u8]) -> io::Result<PathBuf> {
    use win_os::ffi::OsStringExt;
    let (words, rem) = block(data)?.as_chunks::<2>();
    end(rem)?;
    Ok(std::ffi::OsString::from_wide(
        &words
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect::<Vec<_>>(),
    )
    .into())
}

// Native publication needs the exact formats and kind. History metadata, notes,
// titles and indexed text stay in SQLite and never travel with a paste.
pub fn payload(f: &mut Frame, item: &ClipItem) -> Result<()> {
    bytes(f, item.primary_kind.as_str().as_bytes());
    for format in &item.formats {
        if f.len()
            .saturating_add(format.data.len())
            .saturating_add(format.name.len())
            > 128 * 1024 * 1024 - 32
        {
            return Err(Error::Busy);
        }
        bytes(f, format.name.as_bytes());
        number(f, format.win_format_id.map_or(u64::MAX, u64::from));
        number(f, format.priority as u64);
        bytes(f, &format.data);
    }
    Ok(())
}
pub fn read_item(mut data: &[u8]) -> io::Result<Box<ClipItem>> {
    let mut item = Box::new(ClipItem {
        primary_kind: FormatKind::parse(&string(&mut data)?),
        ..Default::default()
    });
    while !data.is_empty() {
        if item.formats.len() >= 65536 {
            return Err(invalid());
        }
        let name = string(&mut data)?;
        let id = take(&mut data)?;
        item.formats.push(ClipFormat {
            name,
            win_format_id: if id == u64::MAX {
                None
            } else {
                Some(id.try_into().map_err(|_| invalid())?)
            },
            priority: take(&mut data)? as i32,
            data: block(&mut data)?.to_vec(),
        });
    }
    Ok(item)
}

pub const MODES: [PasteMode; 4] = [
    PasteMode::AllFormats,
    PasteMode::Original,
    PasteMode::PlainText,
    PasteMode::CopyOnly,
];
pub const OUTCOMES: [PasteOutcome; 7] = [
    PasteOutcome::Sent,
    PasteOutcome::Copied,
    PasteOutcome::Elevated,
    PasteOutcome::FocusLost,
    PasteOutcome::ModifiersHeld,
    PasteOutcome::InputBlocked,
    PasteOutcome::ClipboardChanged,
];
pub fn tag<T: PartialEq>(table: &[T], v: T) -> io::Result<u8> {
    table
        .iter()
        .position(|i| *i == v)
        .map(|i| i as u8)
        .ok_or_else(invalid)
}

// Only background workers wait for a reply. Timeouts fail closed, and a late
// acknowledgement can never authorize another write.
type Pending = Mutex<HashMap<u64, mpsc::Sender<Result<()>>>>;
#[derive(Clone)]
pub struct Peer {
    pub tx: Tx,
    pending: Arc<Pending>,
}
impl Peer {
    pub fn new(tx: Tx) -> Self {
        Self {
            tx,
            pending: Arc::default(),
        }
    }
    pub fn request(&self, mut f: Frame, wait: Duration) -> Result<()> {
        static SERIAL: AtomicU64 = AtomicU64::new(1);
        let ticket = SERIAL.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.pending
            .lock()
            .map_err(|_| Error::Stopped)?
            .insert(ticket, tx);
        number(&mut f, ticket);
        let result =
            send(&self.tx, f).and_then(|()| rx.recv_timeout(wait).map_err(|_| Error::Stopped)?);
        self.pending
            .lock()
            .map_err(|_| Error::Stopped)?
            .remove(&ticket);
        result
    }
    pub fn complete(&self, mut data: &[u8]) -> Result<()> {
        let ticket = take(&mut data)?;
        let result = if data.is_empty() {
            Ok(())
        } else {
            Err(Error::Native(string(&mut data)?))
        };
        if let Some(response) = self
            .pending
            .lock()
            .map_err(|_| Error::Stopped)?
            .remove(&ticket)
        {
            let _ = response.send(result);
        }
        Ok(())
    }
}
pub fn ticket(data: &mut &[u8]) -> io::Result<u64> {
    let n = data.len().checked_sub(8).ok_or_else(invalid)?;
    let tail = data.split_off(n..).ok_or_else(invalid)?;
    Ok(u64::from_le_bytes(tail.try_into().map_err(|_| invalid())?))
}
pub fn reply(tx: &Tx, id: u64, result: Result<()>) -> Result<()> {
    let mut f = frame(REPLY);
    number(&mut f, id);
    if let Err(e) = result {
        bytes(&mut f, e.to_string().as_bytes());
    }
    send(tx, f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_offer_preserves_notes_and_rejects_malformed_frames() {
        use crate::updates::{NOTES_LIMIT, Release};
        let offer = Release::new("9.8.7", "### 简体中文\n- 更新");
        let mut data = release_frame(&offer);
        assert_eq!(read_release(&data[1..]).unwrap(), offer);
        assert!(read_release(&data[1..data.len() - 1]).is_err());
        data.push(0);
        assert!(read_release(&data[1..]).is_err());
        assert!(read_release(&release_frame(&Release::new("../", ""))[1..]).is_err());
        let mut huge = frame_bytes(AVAILABLE, b"1.0.0");
        bytes(&mut huge, &vec![b'x'; NOTES_LIMIT + 1]);
        assert!(read_release(&huge[1..]).is_err());
    }

    #[test]
    fn retirement_transfers_only_numeric_anchors_and_rejects_invalid_frames() {
        let position = crate::history::Bookmark {
            group: Some(42),
            selected: None,
            top: Some(71),
            fraction: 0.375,
        };
        let mut data = frame_u64(RETIRE, 2);
        bookmark(&mut data, Some(position));
        assert_eq!(data.len(), 9 + 32);
        assert_eq!(read_bookmark(&data[9..]).unwrap(), Some(position));
        assert!(read_bookmark(&data[10..]).is_err());
        data[33..].copy_from_slice(&u64::from(f32::NAN.to_bits()).to_le_bytes());
        assert!(read_bookmark(&data[9..]).is_err());
        assert_eq!(read_bookmark(&[]).unwrap(), None);
    }
}
