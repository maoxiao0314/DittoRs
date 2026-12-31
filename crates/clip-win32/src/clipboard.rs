use std::{
    thread,
    time::{Duration, Instant},
};

use clip_core::{
    formats::standard_id,
    model::{ClipFormat, ClipItem, FormatKind},
    policy::{CapturePolicy, HISTORY_FORMAT, excludes_capture},
};
use clip_platform::engine::{DebounceRetry, Engine, SelfWriteGuard};
use windows::{
    Win32::{
        Foundation::{
            ERROR_CLIPBOARD_NOT_OPEN, ERROR_SUCCESS, GetLastError, HANDLE, HGLOBAL, HWND,
            SetLastError, WIN32_ERROR,
        },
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

use crate::{Error, PasteGuard, Result, i18n};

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

fn recorded_sequence(locked: u32, closed: u32, confirmed: Option<u32>) -> u32 {
    // CloseClipboard can add synthesized formats. Accept a new sequence only
    // if it stayed stable across the owner check. Later changes cancel paste.
    if closed != 0 && confirmed == Some(closed) {
        closed
    } else {
        locked
    }
}

fn retry<T>(
    read: bool,
    mut operation: impl FnMut() -> Result<T>,
    mut wait: impl FnMut(Duration),
) -> Result<T> {
    for attempt in 0..9 {
        match operation() {
            Err(Error::Busy) => wait(DebounceRetry::backoff(read, attempt)),
            result => return result,
        }
    }
    operation()
}

fn enumeration_end(code: WIN32_ERROR) -> Result<()> {
    match code {
        ERROR_SUCCESS => Ok(()),
        ERROR_CLIPBOARD_NOT_OPEN => Err(Error::Busy),
        _ => Err(Error::Native(
            std::io::Error::from_raw_os_error(code.0 as i32).to_string(),
        )),
    }
}

struct Clipboard;

impl Clipboard {
    fn open(owner: HWND) -> Result<Self> {
        // SAFETY: Reads and writes use the pump's live hidden window. Only EmptyClipboard
        // transfers ownership. A NULL opener can lose its lock during enumeration.
        unsafe { OpenClipboard(Some(owner)) }.map_err(|_| Error::Busy)?;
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
                    enumeration_end(GetLastError())?;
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

pub(crate) unsafe fn copy_global(
    mem: HGLOBAL,
    limit: usize,
    over_limit: &mut bool,
) -> Option<Vec<u8>> {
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
    owner: &crate::target::CaptureWindow,
    policy: &CapturePolicy,
    engine: &Engine,
    clock: Instant,
    notified: u32,
    generation: u32,
) -> Result<(u32, Capture)> {
    retry(
        true,
        || {
            let clipboard = Clipboard::open(HWND(owner.hwnd as _))?;
            // A browser can publish several formats between notification and OpenClipboard.
            // Attribute the snapshot using the owner and sequence under the same lock.
            let current = sequence();
            if engine.writes.matches(clock.elapsed(), current, None)
                || (current != 0 && engine.reads.last == Some(current))
            {
                return Ok((current, Capture::Own));
            }
            let app = owner.owner_app(generation, current).unwrap_or_default();
            let formats = clipboard.formats()?;
            let result = collect(policy, &app, &formats, |id, limit, exceeded| {
                clipboard.read(id, limit, exceeded)
            });
            // A delayed renderer may advance the sequence while we hold the clipboard.
            let final_seq = sequence();
            Ok((if final_seq == 0 { notified } else { final_seq }, result))
        },
        thread::sleep,
    )
}

fn collect(
    policy: &CapturePolicy,
    app: &str,
    formats: &[(u32, String)],
    mut read: impl FnMut(u32, usize, &mut bool) -> Option<Vec<u8>>,
) -> Capture {
    // Check presence-only exclusions before fetching even the history DWORD.
    let Some(delay) = policy.capture_delay(app, &[]) else {
        return Capture::Ignored(if app.is_empty() {
            "unknown_source"
        } else {
            "blocked_app"
        });
    };
    if policy.privacy.options().system_markers
        && formats.iter().any(|(_, name)| excludes_capture(name))
    {
        return Capture::Ignored("privacy_marker");
    }
    if policy.privacy.options().system_markers
        && let Some((id, _)) = formats
            .iter()
            .find(|(_, name)| name.eq_ignore_ascii_case(HISTORY_FORMAT))
    {
        // GlobalAlloc can round up the allocation beyond the four-byte DWORD.
        let flag = read(*id, 64, &mut false)
            .and_then(|bytes| bytes.first_chunk().copied())
            .map(u32::from_le_bytes);
        if policy
            .capture_delay(app, &[(HISTORY_FORMAT, flag)])
            .is_none()
        {
            return Capture::Ignored("privacy_marker");
        }
    }

    let mut item = ClipItem {
        primary_kind: FormatKind::Custom,
        ..ClipItem::captured(app.to_owned())
    };
    let mut over_limit = false;
    let mut unicode_pending = formats
        .iter()
        .any(|(id, name)| *id == 13 && policy.format_kind(name).is_some());
    let mut unicode_over_limit = false;
    policy.capture_formats(&mut item, formats, |id, limit| {
        if unicode_over_limit {
            return None;
        }
        let mut exceeded = false;
        let bytes = read(id, limit, &mut exceeded);
        over_limit |= exceeded;
        if id == 13 {
            unicode_pending = false;
            unicode_over_limit = exceeded;
        }
        bytes
    });
    // A higher priority image or file list can exhaust the budget before Unicode is read.
    if unicode_pending || unicode_over_limit {
        clip_core::privacy::wipe(&mut item);
        return Capture::Ignored("size_limit");
    }
    if !item.formats.is_empty() {
        Capture::Item(Box::new(item))
    } else if over_limit || policy.max_format_bytes == 0 || policy.max_total_bytes == 0 {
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
        return Err(crate::native(windows::core::Error::from_thread()));
    }
    Ok(id)
}

fn allocate(bytes: &[u8]) -> Result<Owned<HGLOBAL>> {
    if bytes.is_empty() {
        return Err(Error::Invalid(i18n::empty()));
    }
    // SAFETY: Write exactly the allocation length while locked. Owned frees untransferred handles.
    unsafe {
        let mem = Owned::new(
            GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()).map_err(crate::native)?,
        );
        let ptr = GlobalLock(*mem).cast::<u8>();
        if ptr.is_null() {
            return Err(crate::native(windows::core::Error::from_thread()));
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        let _ = GlobalUnlock(*mem);
        Ok(mem)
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
    writes: &mut SelfWriteGuard,
    clock: Instant,
    guard: PasteGuard,
    active: impl Fn() -> bool,
) -> Result<u32> {
    if !active() {
        return Err(Error::Stopped);
    }
    if owner.is_invalid() || formats.is_empty() {
        return Err(Error::Invalid(i18n::missing()));
    }
    let prepared = prepare(formats)?;
    let clipboard = retry(false, || Clipboard::open(owner), thread::sleep)?;
    if !active() {
        return Err(Error::Stopped);
    }
    guard.begin_write(sequence())?;
    // A cross-process claim may block while the desktop locks.
    if !active() {
        return Err(Error::Stopped);
    }
    // SAFETY: The guard holds an exclusive open with a non-null clipboard owner.
    unsafe { EmptyClipboard().map_err(crate::native)? };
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
    let seq = recorded_sequence(locked, closed, owned.then(sequence));
    writes.record(clock.elapsed(), seq, None);
    result.map_err(crate::native)?;
    Ok(seq)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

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
        let Capture::Item(mut item) = collect(&policy, "Excel.exe", &source, |id, _, _| {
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
            let read =
                |_, limit, exceeded: &mut bool| unsafe { copy_global(*mem, limit, exceeded) };
            assert!(read(id, bytes.len() - 1, &mut false).is_none());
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
                    (attempts == success_at).then_some(()).ok_or(Error::Busy)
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
    fn lost_open_during_enumeration_discards_partial_formats_and_rechecks_privacy() -> Result<()> {
        let mut attempts = 0;
        let mut delays = Vec::new();
        let result = retry(
            true,
            || {
                attempts += 1;
                let mut formats = vec![(13, "CF_UNICODETEXT".into())];
                if attempts == 1 {
                    enumeration_end(WIN32_ERROR(1418))?;
                } else {
                    formats.push((0xc001, "Clipboard Viewer Ignore".into()));
                    enumeration_end(ERROR_SUCCESS)?;
                }
                Ok(collect(
                    &CapturePolicy::default(),
                    "",
                    &formats,
                    |_, _, _| panic!("read with incomplete or private format list"),
                ))
            },
            |d| delays.push(d.as_millis()),
        )?;
        assert_eq!(attempts, 2);
        assert_eq!(delays, [1]);
        assert!(matches!(result, Capture::Ignored("privacy_marker")));
        assert!(matches!(
            retry(
                true,
                || enumeration_end(WIN32_ERROR(5)),
                |_| panic!("unexpected retry")
            ),
            Err(Error::Native(_))
        ));
        Ok(())
    }

    #[test]
    fn capture_contention_uses_short_exponential_backoff() {
        let mut delays = Vec::new();
        assert!(
            retry(
                true,
                || Err::<(), _>(Error::Busy),
                |d| delays.push(d.as_millis())
            )
            .is_err()
        );
        assert_eq!(delays, [1, 2, 4, 8, 16, 16, 16, 16, 16]);
    }

    #[test]
    fn explicit_marker_opt_out_reads_only_the_actual_payload() {
        let policy = CapturePolicy {
            privacy: clip_core::policy::PrivacyRules::compile(clip_core::policy::PrivacySettings {
                system_markers: false,
                ..Default::default()
            })
            .unwrap(),
            ..Default::default()
        };
        let formats = [
            (13, "CF_UNICODETEXT".into()),
            (0xc001, HISTORY_FORMAT.into()),
            (0xc002, "Clipboard Viewer Ignore".into()),
        ];
        let result = collect(&policy, "", &formats, |id, _, _| {
            assert_eq!(id, 13);
            Some(vec![65, 0, 0, 0])
        });
        assert!(matches!(result,Capture::Item(item) if item.preview_text=="A"));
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
        let never = |_, _, _: &mut bool| panic!("unexpected clipboard read");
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
            let result = collect(&policy, "", &formats, |id, _, _| {
                assert_eq!(id, 0xc001);
                flag.clone()
            });
            assert!(matches!(result, Capture::Ignored("privacy_marker")));
        }
        let mut reads = Vec::new();
        let result = collect(&policy, "", &formats, |id, _, _| {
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
        let no_data = |_, _, _: &mut bool| None;
        assert!(matches!(
            collect(&policy, "", &[], no_data),
            Capture::Empty(_)
        ));
        let text = ClipItem::text("export PATH=/usr/bin")
            .formats
            .remove(0)
            .data;
        assert!(
            matches!(collect(&policy, "", &formats, |_, _, _| Some(text.clone())),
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
    fn oversized_unicode_rejects_synthesized_ansi_and_other_formats() -> Result<()> {
        let formats = [
            (1, "CF_TEXT".into()),
            (7, "CF_OEMTEXT".into()),
            (13, "CF_UNICODETEXT".into()),
            (0xc001, "HTML Format".into()),
        ];
        for limit in [160, CapturePolicy::default().max_format_bytes] {
            let mut bytes = ClipItem::text("中文😀").formats.remove(0).data;
            bytes.truncate(8);
            bytes.resize(limit, b'A');
            bytes.extend([0, 0]);
            let mem = allocate(&bytes)?;
            for (max_format_bytes, max_total_bytes) in [(limit, limit + 64), (limit + 64, limit)] {
                let policy = CapturePolicy {
                    max_format_bytes,
                    max_total_bytes,
                    ..Default::default()
                };
                let result = collect(&policy, "", &formats, |id, budget, exceeded| {
                    assert_eq!(id, 13);
                    // SAFETY: the synthetic allocation outlives this synchronous copy.
                    unsafe { copy_global(*mem, budget, exceeded) }
                });
                assert!(matches!(result, Capture::Ignored("size_limit")));
            }
        }
        Ok(())
    }

    #[test]
    fn image_consuming_the_total_budget_cannot_drop_unicode_silently() {
        let policy = CapturePolicy {
            max_format_bytes: 160,
            max_total_bytes: 160,
            ..Default::default()
        };
        let formats = [
            (8, "CF_DIB".into()),
            (13, "CF_UNICODETEXT".into()),
            (1, "CF_TEXT".into()),
            (7, "CF_OEMTEXT".into()),
        ];
        let result = collect(&policy, "test.exe", &formats, |id, budget, _| {
            assert_eq!((id, budget), (8, 160));
            Some(vec![0; 160])
        });
        assert!(matches!(result, Capture::Ignored("size_limit")));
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
        let result = collect(&policy, "test.exe", &formats, |id, limit, _| {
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
        let mut writes = SelfWriteGuard::default();
        assert!(!writes.matches(Duration::ZERO, 0, None));
        let published = recorded_sequence(41, 42, Some(42));
        writes.record(Duration::ZERO, published, None);
        assert_eq!(published, 42);
        assert!(!writes.matches(Duration::ZERO, 41, None));
        assert!(writes.matches(Duration::ZERO, 42, None));
        assert!(writes.matches(Duration::ZERO, 42, None));
        assert!(!writes.matches(Duration::ZERO, 43, None));
        assert!(!writes.matches(Duration::from_secs(2), 42, None));
    }

    #[test]
    fn a_racing_copy_after_close_is_never_adopted_as_our_write() {
        for (closed, confirmed) in [(42, None), (42, Some(43)), (0, Some(0))] {
            let mut writes = SelfWriteGuard::default();
            let published = recorded_sequence(41, closed, confirmed);
            writes.record(Duration::ZERO, published, None);
            assert_eq!(published, 41);
            assert!(writes.matches(Duration::ZERO, 41, None));
            assert!(!writes.matches(Duration::ZERO, 42, None));
            assert!(!writes.matches(Duration::ZERO, 43, None));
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
