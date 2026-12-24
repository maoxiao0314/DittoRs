use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use clip_core::{
    formats::standard_id,
    model::{ClipFormat, ClipItem, FormatKind},
    policy::{CapturePolicy, HISTORY_FORMAT, excludes_capture},
};
use jiff::Timestamp;
use windows::{
    Win32::{
        Foundation::{ERROR_SUCCESS, GetLastError, HANDLE, HGLOBAL, HWND, SetLastError},
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
                GetClipboardFormatNameW, GetClipboardOwner, GetClipboardSequenceNumber,
                OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
            },
            Memory::{
                GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
            },
        },
    },
    core::{Owned, PCWSTR},
};

use crate::{Error, Popup, Result, Target, i18n};

// Only standardized formats whose handles are HGLOBAL may enter this path.
const STANDARD: &[(u32, &str)] = &[
    (1, "CF_TEXT"),
    (4, "CF_SYLK"),
    (5, "CF_DIF"),
    (6, "CF_TIFF"),
    (7, "CF_OEMTEXT"),
    (8, "CF_DIB"),
    (10, "CF_PENDATA"),
    (11, "CF_RIFF"),
    (12, "CF_WAVE"),
    (13, "CF_UNICODETEXT"),
    (15, "CF_HDROP"),
    (16, "CF_LOCALE"),
    (17, "CF_DIBV5"),
    (0x81, "CF_DSPTEXT"),
];

pub(crate) enum Capture {
    Item(Box<ClipItem>),
    Ignored(&'static str),
    Own,
    Empty(Duration),
}

/// Current system clipboard sequence. Zero cannot establish identity.
pub fn sequence() -> u32 {
    // SAFETY: The sequence query has no arguments or ownership requirements.
    unsafe { GetClipboardSequenceNumber() }
}

pub(crate) struct SelfWrites {
    epoch: Instant,
    sequence: AtomicU32,
    expiry_ms: AtomicU64,
}

impl Default for SelfWrites {
    fn default() -> Self {
        Self {
            epoch: Instant::now(),
            sequence: AtomicU32::new(0),
            expiry_ms: AtomicU64::new(0),
        }
    }
}

impl SelfWrites {
    fn record(&self, locked: u32, closed: u32, confirmed: Option<u32>) -> u32 {
        // CloseClipboard can add synthesized formats. Accept a new sequence only
        // if it stayed stable across the owner check. Later changes cancel paste.
        let seq = if closed != 0 && confirmed == Some(closed) {
            closed
        } else {
            locked
        };
        self.expiry_ms.store(
            self.epoch.elapsed().as_millis() as u64 + 2000,
            Ordering::Relaxed,
        );
        self.sequence.store(seq, Ordering::Release);
        seq
    }

    fn matches(&self, seq: u32) -> bool {
        seq != 0
            && self.sequence.load(Ordering::Acquire) == seq
            && (self.epoch.elapsed().as_millis() as u64) < self.expiry_ms.load(Ordering::Relaxed)
    }
}

fn retry(read: bool, mut open: impl FnMut() -> bool, mut wait: impl FnMut(Duration)) -> Result<()> {
    let (mut delay, ceiling) = if read { (1, 16) } else { (10, 200) };
    for attempt in 0..10 {
        if open() {
            return Ok(());
        }
        if attempt < 9 {
            wait(Duration::from_millis(delay));
            delay = (delay * 2).min(ceiling);
        }
    }
    Err(Error::Busy)
}

struct Clipboard;

impl Clipboard {
    fn open(owner: Option<HWND>) -> Result<Self> {
        retry(
            owner.is_none(),
            || {
                // SAFETY: Reads pass None. Writes supply the daemon's live owner window.
                unsafe { OpenClipboard(owner).is_ok() }
            },
            thread::sleep,
        )?;
        Ok(Self)
    }

    fn formats(&self) -> Result<Vec<(u32, String)>> {
        let mut formats = Vec::new();
        let mut id = 0;
        loop {
            // SAFETY: The guard holds the clipboard open and id is zero or the preceding result.
            unsafe {
                SetLastError(ERROR_SUCCESS);
                id = EnumClipboardFormats(id);
                if id == 0 {
                    if GetLastError() != ERROR_SUCCESS {
                        return Err(windows::core::Error::from_thread().into());
                    }
                    return Ok(formats);
                }
            }
            if let Some((_, name)) = STANDARD.iter().find(|(value, _)| *value == id) {
                formats.push((id, (*name).to_owned()));
            } else if id >= 0xc000 {
                let mut buf = [0u16; 256];
                // SAFETY: The registered ID was enumerated and the output slice includes room for NUL.
                let len = unsafe { GetClipboardFormatNameW(id, &mut buf) };
                if len <= 0 {
                    return Err(Error::Invalid(i18n::privacy_markers()));
                }
                formats.push((id, String::from_utf16_lossy(&buf[..len as usize])));
            }
        }
    }

    fn read(&self, id: u32, limit: usize, over_limit: &mut bool) -> Option<Vec<u8>> {
        // SAFETY: Approved HGLOBALs remain owned and locked against replacement by the clipboard.
        unsafe { copy_global(HGLOBAL(GetClipboardData(id).ok()?.0), limit, over_limit) }
    }
}

unsafe fn copy_global(mem: HGLOBAL, limit: usize, over_limit: &mut bool) -> Option<Vec<u8>> {
    // SAFETY: The caller holds the allocation alive. Only read its locked, size-checked extent.
    unsafe {
        let size = GlobalSize(mem);
        *over_limit |= size > limit;
        if size == 0 || size > limit || size > isize::MAX as usize {
            return None;
        }
        let ptr = GlobalLock(mem).cast::<u8>();
        if ptr.is_null() {
            return None;
        }
        let data = std::slice::from_raw_parts(ptr, size).to_vec();
        let _ = GlobalUnlock(mem);
        Some(data)
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: Every constructed guard represents one successful open on this worker.
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

pub(crate) fn capture(
    policy: &CapturePolicy,
    writes: &SelfWrites,
    last: Option<u32>,
    notified: u32,
) -> Result<(u32, Capture)> {
    let clipboard = Clipboard::open(None)?;
    // A browser can publish several formats between notification and OpenClipboard.
    // Attribute the snapshot using the owner and sequence under the same lock.
    let current = sequence();
    if writes.matches(current) || (current != 0 && last == Some(current)) {
        return Ok((current, Capture::Own));
    }
    let app = crate::target::owner_app().unwrap_or_default();
    let formats = clipboard.formats()?;
    let mut over_limit = false;
    let mut result = collect(policy, &app, &formats, |id, limit| {
        clipboard.read(id, limit, &mut over_limit)
    });
    if over_limit && matches!(result, Capture::Empty(_)) {
        result = Capture::Ignored("size_limit");
    }
    // A delayed renderer may advance the sequence while we hold the clipboard.
    let final_seq = sequence();
    Ok((if final_seq == 0 { notified } else { final_seq }, result))
}

fn collect(
    policy: &CapturePolicy,
    app: &str,
    formats: &[(u32, String)],
    mut read: impl FnMut(u32, usize) -> Option<Vec<u8>>,
) -> Capture {
    // Check presence-only exclusions before fetching even the history DWORD.
    let Some(delay) = policy.capture_delay(app, &[]) else {
        return Capture::Ignored(if app.is_empty() {
            "unknown_source"
        } else {
            "blocked_app"
        });
    };
    if formats.iter().any(|(_, name)| excludes_capture(name)) {
        return Capture::Ignored("privacy_marker");
    }
    if let Some((id, _)) = formats
        .iter()
        .find(|(_, name)| name.eq_ignore_ascii_case(HISTORY_FORMAT))
    {
        // GlobalAlloc can round up the allocation beyond the four-byte DWORD.
        let flag = read(*id, 64)
            .and_then(|bytes| bytes.first_chunk().copied())
            .map(u32::from_le_bytes);
        if policy
            .capture_delay(app, &[(HISTORY_FORMAT, flag)])
            .is_none()
        {
            return Capture::Ignored("privacy_marker");
        }
    }

    let now = Timestamp::now().as_millisecond();
    let mut item = ClipItem {
        primary_kind: FormatKind::Custom,
        created_at_ms: now,
        last_used_at_ms: now,
        source_app: (!app.is_empty()).then(|| app.to_owned()),
        ..Default::default()
    };
    policy.capture_formats(&mut item, formats, read);
    if !item.formats.is_empty() {
        Capture::Item(Box::new(item))
    } else if policy.max_format_bytes == 0 || policy.max_total_bytes == 0 {
        Capture::Ignored("size_limit")
    } else if !formats.is_empty()
        && !formats
            .iter()
            .any(|(_, name)| policy.format_kind(name).is_some())
    {
        Capture::Ignored("unsupported_format")
    } else {
        Capture::Empty(delay)
    }
}

fn format_id(format: &ClipFormat) -> Result<u32> {
    if let Some(&(id, _)) = STANDARD
        .iter()
        .find(|(_, name)| name.eq_ignore_ascii_case(&format.name))
    {
        if format.win_format_id.is_some_and(|stored| stored != id) {
            return Err(Error::Invalid(i18n::format_id()));
        }
        return Ok(id);
    }
    if standard_id(&format.name).is_some()
        || format.win_format_id.is_some_and(|id| id < 0xc000)
        || format.name.is_empty()
        || format.name.contains('\0')
        || format.name.encode_utf16().count() > 255
    {
        return Err(Error::Invalid(i18n::unsupported()));
    }
    let name: Vec<u16> = format.name.encode_utf16().chain([0]).collect();
    // SAFETY: The NUL-terminated UTF-16 buffer is alive for this registration.
    let id = unsafe { RegisterClipboardFormatW(PCWSTR(name.as_ptr())) };
    if id == 0 {
        return Err(windows::core::Error::from_thread().into());
    }
    Ok(id)
}

fn allocate(bytes: &[u8]) -> Result<Owned<HGLOBAL>> {
    if bytes.is_empty() {
        return Err(Error::Invalid(i18n::empty()));
    }
    // SAFETY: Write exactly the allocation length while locked. Owned frees untransferred handles.
    unsafe {
        let mem = Owned::new(GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len())?);
        let ptr = GlobalLock(*mem).cast::<u8>();
        if ptr.is_null() {
            return Err(windows::core::Error::from_thread().into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        let _ = GlobalUnlock(*mem);
        Ok(mem)
    }
}

enum Origin {
    Replay,
    Secret(Box<dyn Fn() -> bool + Send>),
    Popup(Popup),
    Direct(Target),
}

/// Shared by the app and the worker until one claims the pending operation.
#[derive(Clone, Default)]
pub struct PasteCancellation(Arc<AtomicU8>);

impl PasteCancellation {
    const PENDING: u8 = 0;
    const CANCELLED: u8 = 1;
    const WRITING: u8 = 2;

    fn claim(&self, state: u8) -> bool {
        self.0
            .compare_exchange(Self::PENDING, state, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Returns true only if this call prevented publication.
    pub fn cancel(&self) -> bool {
        self.claim(Self::CANCELLED)
    }
}

pub struct PasteGuard {
    cancellation: PasteCancellation,
    expected: u32,
    origin: Origin,
}

impl PasteGuard {
    pub fn cancellation(&self) -> PasteCancellation {
        self.cancellation.clone()
    }

    fn begin_write(&self, current: u32) -> Result<()> {
        self.check(current)?;
        if !self.cancellation.claim(PasteCancellation::WRITING) {
            return Err(Error::Invalid(i18n::cancelled()));
        }
        Ok(())
    }

    pub(crate) fn secret(expected: u32, permitted: Box<dyn Fn() -> bool + Send>) -> Self {
        Self {
            expected,
            cancellation: PasteCancellation::default(),
            origin: Origin::Secret(permitted),
        }
    }

    pub fn replay(sequence: u32) -> Self {
        Self {
            expected: sequence,
            cancellation: PasteCancellation::default(),
            origin: Origin::Replay,
        }
    }

    pub fn selection(popup: Popup) -> Self {
        Self {
            expected: sequence(),
            cancellation: PasteCancellation::default(),
            origin: Origin::Popup(popup),
        }
    }

    pub fn direct(sequence: u32, target: Target) -> Self {
        Self {
            expected: sequence,
            cancellation: PasteCancellation::default(),
            origin: Origin::Direct(target),
        }
    }

    pub(crate) fn is_direct(&self) -> bool {
        matches!(self.origin, Origin::Direct(_))
    }

    fn check(&self, current: u32) -> Result<()> {
        if self.expected != current || (current == 0 && !matches!(self.origin, Origin::Popup(_))) {
            return Err(Error::Invalid(i18n::copy_changed()));
        }
        let active = match &self.origin {
            Origin::Replay => true,
            Origin::Secret(permitted) => {
                if !permitted() {
                    return Err(Error::Invalid(i18n::expired()));
                }
                true
            }
            Origin::Popup(p) => p.is_visible() && p.is_foreground(),
            Origin::Direct(target) => target.is_foreground(),
        };
        if !active {
            return Err(Error::Invalid(i18n::copy_focus()));
        }
        Ok(())
    }
}

fn check_payload(formats: &[ClipFormat], mut remaining: usize) -> Result<()> {
    for format in formats {
        remaining = remaining
            .checked_sub(format.data.len())
            .ok_or_else(|| Error::Invalid(i18n::paste_size()))?;
    }
    Ok(())
}

pub(crate) fn prepare(formats: &[ClipFormat]) -> Result<Vec<(u32, Owned<HGLOBAL>)>> {
    let mut remaining = clip_core::transform::MAX_PASTE_BYTES;
    check_payload(formats, remaining)?;
    let mut prepared = Vec::new();
    prepared
        .try_reserve_exact(formats.len())
        .map_err(|_| Error::Invalid(i18n::paste_size()))?;
    for format in formats {
        let id = format_id(format)?;
        if prepared.iter().any(|&(previous, _)| previous == id) {
            return Err(Error::Invalid(i18n::duplicate()));
        }
        let memory = allocate(&format.data)?;
        // SAFETY: The unlocked allocation is owned locally until publication.
        let actual = unsafe { GlobalSize(*memory) };
        if actual < format.data.len() {
            return Err(Error::Invalid(i18n::paste_size()));
        }
        remaining = remaining
            .checked_sub(actual)
            .ok_or_else(|| Error::Invalid(i18n::paste_size()))?;
        prepared.push((id, memory));
    }
    Ok(prepared)
}

pub(crate) fn write(
    owner: HWND,
    formats: &[ClipFormat],
    writes: &SelfWrites,
    guard: PasteGuard,
    stopping: &AtomicBool,
) -> Result<u32> {
    if owner.is_invalid() || formats.is_empty() {
        return Err(Error::Invalid(i18n::missing()));
    }
    let prepared = prepare(formats)?;
    let clipboard = Clipboard::open(Some(owner))?;
    if stopping.load(Ordering::Acquire) {
        return Err(Error::Stopped);
    }
    guard.begin_write(sequence())?;
    // SAFETY: The guard holds an exclusive open with a non-null clipboard owner.
    unsafe { EmptyClipboard()? };
    let result = prepared.into_iter().try_for_each(|(id, mem)| {
        // SAFETY: This unlocked movable allocation passes to Windows only on success.
        unsafe { SetClipboardData(id, Some(HANDLE(mem.0)))? };
        let _ = Owned::into_raw(mem);
        Ok::<_, windows::core::Error>(())
    });
    if result.is_err() {
        // SAFETY: The same guard still owns the clipboard. Discard an incomplete format set.
        unsafe {
            let _ = EmptyClipboard();
        }
    }
    let locked = sequence();
    drop(clipboard);
    let closed = sequence();
    // SAFETY: Compare the borrowed HWND with the live daemon window without dereferencing it.
    let owned = unsafe { GetClipboardOwner() }.ok() == Some(owner);
    let seq = writes.record(locked, closed, owned.then(sequence));
    result?;
    Ok(seq)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_memory_budget_covers_all_formats_before_allocation() {
        let formats = [ClipFormat::unicode("a"), ClipFormat::unicode("b")];
        assert!(check_payload(&formats, 8).is_ok());
        assert!(check_payload(&formats, 7).is_err());
    }

    #[test]
    fn cancellation_and_publication_are_mutually_exclusive() {
        let guard = PasteGuard::replay(9);
        let cancel = guard.cancellation();
        assert!(cancel.cancel());
        assert!(guard.begin_write(9).is_err());

        let guard = PasteGuard::replay(9);
        let cancel = guard.cancellation();
        assert!(guard.begin_write(8).is_err());
        assert!(guard.begin_write(9).is_ok());
        assert!(!cancel.cancel());
        assert!(guard.begin_write(9).is_err());
    }

    #[test]
    fn clipboard_change_during_load_or_backoff_invalidates_replay() {
        let guard = PasteGuard::replay(8);
        assert!(guard.check(8).is_ok());
        assert!(guard.check(9).is_err());
        assert!(PasteGuard::replay(0).check(0).is_err());
        let live = std::sync::Arc::new(AtomicBool::new(true));
        let current = live.clone();
        let secret = PasteGuard::secret(8, Box::new(move || current.load(Ordering::Acquire)));
        assert!(secret.check(8).is_ok());
        live.store(false, Ordering::Release);
        assert!(secret.check(8).is_err());
    }

    #[test]
    fn office_formats_are_registered_by_name_and_replayed_in_owner_order() -> Result<()> {
        let policy = CapturePolicy {
            custom_formats: vec!["Biff12".into(), "Office Drawing Shape Format".into()],
            ..Default::default()
        };
        let source = [
            (0xc040, "Biff12".to_owned()),
            (0xc041, "HTML Format".to_owned()),
            (0xc042, "Office Drawing Shape Format".to_owned()),
            (13, "CF_UNICODETEXT".to_owned()),
        ];
        let text = ClipItem::text("单元格").formats.remove(0).data;
        let data = |id| match id {
            13 => text.clone(),
            0xc040 => vec![0, 255, 1, 0, 128, 0],
            0xc041 => b"<b>Cell</b>\0".to_vec(),
            0xc042 => vec![1, 2, 0, 0, 0, 9],
            _ => panic!(),
        };
        let mut reads = Vec::new();
        let Capture::Item(mut item) = collect(&policy, "Excel.exe", &source, |id, _| {
            reads.push(id);
            Some(data(id))
        }) else {
            panic!("Missing Office data")
        };
        assert_eq!(reads, [13, 0xc041, 0xc040, 0xc042]);
        assert_eq!(item.formats.len(), source.len());
        assert!(item.formats[..3].iter().all(|f| f.win_format_id.is_none()));
        let name_id = format_id(&item.formats[0])?;
        item.formats[0].win_format_id = Some(if name_id == 0xc001 { 0xc002 } else { 0xc001 });
        let prepared = prepare(&item.formats)?;
        assert_eq!(prepared[0].0, name_id);
        assert_eq!(prepared[3].0, 13);
        for ((src_id, name), ((id, mem), format)) in
            source.iter().zip(prepared.iter().zip(&item.formats))
        {
            assert_eq!(&format.name, name);
            if *src_id != 13 {
                assert!(*id >= 0xc000);
                let mut buf = [0u16; 256];
                // SAFETY: The ID is registered by prepare and buf holds the complete name.
                let len = unsafe { GetClipboardFormatNameW(*id, &mut buf) };
                assert!(len > 0);
                assert!(String::from_utf16_lossy(&buf[..len as usize]).eq_ignore_ascii_case(name));
            }
            let expected = data(*src_id);
            // SAFETY: All these handles are local allocations still owned by prepared.
            let actual = unsafe { copy_global(**mem, usize::MAX, &mut false) }.unwrap();
            assert_eq!(&actual[..expected.len()], expected);
            assert!(actual[expected.len()..].iter().all(|&b| b == 0));
        }
        item.formats.push(item.formats[0].clone());
        assert!(prepare(&item.formats).is_err());
        Ok(())
    }

    #[test]
    fn native_global_memory_roundtrips_text_image_and_dropfiles() -> Result<()> {
        let mut dib = vec![0; 44];
        dib[0] = 40;
        dib[4] = 1;
        dib[8] = 1;
        dib[12] = 1;
        dib[14] = 24;
        dib[40..].copy_from_slice(&[3, 2, 1, 0]);
        let mut files = vec![0; 20];
        files[0] = 20;
        files[16] = 1;
        files.extend("C:\\测试.txt\0\0".encode_utf16().flat_map(u16::to_le_bytes));
        let text = ClipItem::text("中文😀").formats.remove(0).data;
        for (id, name, bytes, kind) in [
            (13, "CF_UNICODETEXT", text, FormatKind::Text),
            (8, "CF_DIB", dib, FormatKind::Image),
            (15, "CF_HDROP", files, FormatKind::Files),
        ] {
            let mem = allocate(&bytes)?;
            // SAFETY: mem is our synthetic allocation, retained throughout the synchronous copy.
            let read = |_, limit| unsafe { copy_global(*mem, limit, &mut false) };
            assert!(read(id, bytes.len() - 1).is_none());
            let formats = [(id, name.to_owned())];
            let Capture::Item(item) = collect(&CapturePolicy::default(), "", &formats, read) else {
                panic!("missing {name}");
            };
            assert_eq!(item.primary_kind, kind);
            assert_eq!(&item.formats[0].data[..bytes.len()], bytes);
            match kind {
                FormatKind::Text => assert_eq!(item.preview_text, "中文😀"),
                FormatKind::Image => {
                    assert_eq!((item.image_width, item.image_height), (Some(1), Some(1)))
                }
                FormatKind::Files => assert_eq!(item.file_paths, [r"C:\测试.txt"]),
                _ => unreachable!(),
            }
        }
        Ok(())
    }

    #[test]
    fn retries_stop_on_success_or_after_ten_attempts() {
        for success_at in [1, 3, 11] {
            let mut attempts = 0;
            let mut delays = Vec::new();
            let result = retry(
                false,
                || {
                    attempts += 1;
                    attempts == success_at
                },
                |d| delays.push(d.as_millis()),
            );
            assert_eq!(attempts, success_at.min(10));
            assert_eq!(result.is_ok(), success_at <= 10);
            assert_eq!(
                delays,
                [10, 20, 40, 80, 160, 200, 200, 200, 200][..attempts - 1]
            );
        }
    }

    #[test]
    fn capture_contention_uses_short_exponential_backoff() {
        let mut delays = Vec::new();
        assert!(retry(true, || false, |d| delays.push(d.as_millis())).is_err());
        assert_eq!(delays, [1, 2, 4, 8, 16, 16, 16, 16, 16]);
    }

    #[test]
    fn privacy_and_blocked_sources_precede_payload_access() {
        let policy = CapturePolicy {
            blocked_apps: vec!["private.exe".into()],
            ..Default::default()
        };
        let mut formats = vec![
            (13, "CF_UNICODETEXT".into()),
            (0xc001, HISTORY_FORMAT.into()),
        ];
        let never = |_, _| panic!("unexpected clipboard read");
        assert!(matches!(
            collect(&policy, "PRIVATE.EXE", &formats, never),
            Capture::Ignored("blocked_app")
        ));
        for name in [
            "ExcludeClipboardContentFromMonitorProcessing",
            "Clipboard Viewer Ignore",
        ] {
            formats.push((0xc002, name.into()));
            assert!(matches!(
                collect(&policy, "", &formats, never),
                Capture::Ignored("privacy_marker")
            ));
            formats.pop();
        }
        for flag in [
            None,
            Some(vec![1]),
            Some(vec![0; 8]),
            Some(vec![2, 0, 0, 0]),
        ] {
            let result = collect(&policy, "", &formats, |id, _| {
                assert_eq!(id, 0xc001);
                flag.clone()
            });
            assert!(matches!(result, Capture::Ignored("privacy_marker")));
        }
        let mut reads = Vec::new();
        let result = collect(&policy, "", &formats, |id, _| {
            reads.push(id);
            Some(if id == 0xc001 {
                vec![1, 0, 0, 0]
            } else {
                vec![0x2d, 0x4e, 0, 0]
            })
        });
        assert_eq!(reads, [0xc001, 13]);
        assert!(matches!(result, Capture::Item(item) if item.preview_text == "中"));
    }

    #[test]
    fn ownerless_browser_clear_then_write_retries_only_the_empty_read() {
        let mut policy = CapturePolicy::default();
        let formats = [(13, "CF_UNICODETEXT".to_owned())];
        let no_data = |_, _| None;
        assert!(matches!(
            collect(&policy, "", &[], no_data),
            Capture::Empty(_)
        ));
        let text = ClipItem::text("export PATH=/usr/bin")
            .formats
            .remove(0)
            .data;
        assert!(
            matches!(collect(&policy, "", &formats, |_, _| Some(text.clone())),
            Capture::Item(item) if item.source_app.is_none() && item.preview_text == "export PATH=/usr/bin")
        );
        policy.ignore_unknown_source = true;
        assert!(matches!(
            collect(&policy, "", &formats, no_data),
            Capture::Ignored("unknown_source")
        ));
        policy.max_total_bytes = 0;
        assert!(matches!(
            collect(&policy, "chrome.exe", &formats, no_data),
            Capture::Ignored("size_limit")
        ));
    }

    #[test]
    fn delayed_formats_obey_whitelist_priority_and_both_budgets() {
        let policy = CapturePolicy {
            custom_formats: vec!["Vendor".into()],
            max_format_bytes: 10,
            max_total_bytes: 12,
            ..Default::default()
        };
        let formats = [
            (0xc001, "Vendor".into()),
            (0xc002, "Unknown".into()),
            (0xc003, "HTML Format".into()),
            (13, "CF_UNICODETEXT".into()),
            (8, "CF_DIB".into()),
        ];
        let mut reads = Vec::new();
        let result = collect(&policy, "test.exe", &formats, |id, limit| {
            reads.push((id, limit));
            let size = match id {
                8 => 11,
                13 => 4,
                0xc003 => 7,
                0xc001 => 2,
                _ => panic!("requested unlisted format"),
            };
            (size <= limit).then(|| vec![0; size])
        });
        assert_eq!(reads, [(8, 10), (13, 10), (0xc003, 8), (0xc001, 1)]);
        assert!(
            matches!(result, Capture::Item(item) if item.formats.len() == 2 && item.primary_kind == FormatKind::Html)
        );
    }

    #[test]
    fn close_advancing_the_sequence_updates_both_paste_and_capture() {
        let writes = SelfWrites::default();
        assert!(!writes.matches(0));
        let published = writes.record(41, 42, Some(42));
        assert_eq!(published, 42);
        assert!(!writes.matches(41));
        assert!(writes.matches(42));
        assert!(writes.matches(42));
        assert!(!writes.matches(43));
        writes.expiry_ms.store(0, Ordering::Relaxed);
        assert!(!writes.matches(42));
    }

    #[test]
    fn a_racing_copy_after_close_is_never_adopted_as_our_write() {
        for (closed, confirmed) in [(42, None), (42, Some(43)), (0, Some(0))] {
            let writes = SelfWrites::default();
            assert_eq!(writes.record(41, closed, confirmed), 41);
            assert!(writes.matches(41));
            assert!(!writes.matches(42));
            assert!(!writes.matches(43));
        }
    }

    #[test]
    fn rejects_non_memory_handles_and_mismatched_ids_before_writing() {
        let mut format = ClipItem::text("x").formats.remove(0);
        assert_eq!(format_id(&format).unwrap(), 13);
        format.win_format_id = Some(2);
        assert!(format_id(&format).is_err());
        format.name = "CF_BITMAP".into();
        assert!(format_id(&format).is_err());
        format.win_format_id = None;
        assert!(format_id(&format).is_err());
        format.name = "Vendor\0Unsafe".into();
        assert!(format_id(&format).is_err());
    }
}
