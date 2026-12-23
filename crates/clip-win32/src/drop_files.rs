use std::{os::windows::ffi::OsStrExt, path::PathBuf};

use clip_core::{
    formats::standard_id,
    model::{ClipFormat, ClipItem, FormatKind},
    policy::CapturePolicy,
};
use jiff::Timestamp;
use zeroize::{Zeroize, Zeroizing};

use crate::{Error, Result, i18n};

const FORMAT: &str = "CF_HDROP";

pub(crate) struct Paths(pub Vec<PathBuf>);

impl Drop for Paths {
    fn drop(&mut self) {
        for path in self.0.drain(..) {
            path.into_os_string().into_encoded_bytes().zeroize();
        }
    }
}

impl Paths {
    // The encoded byte length bounds the UTF-16 unit count on Windows. Avoid
    // traversing path strings or allocating a second representation on the UI.
    pub fn reservation(&self, policy: &CapturePolicy) -> Result<usize> {
        let limit = policy.max_format_bytes.min(policy.max_total_bytes);
        let invalid = || Error::Invalid(i18n::files_limit());
        let mut queued = self
            .0
            .capacity()
            .checked_mul(size_of::<PathBuf>())
            .ok_or_else(invalid)?;
        let mut units = 11usize; // 20-byte header and final NUL.
        for path in &self.0 {
            queued = queued.checked_add(path.capacity()).ok_or_else(invalid)?;
            units = units
                .checked_add(path.as_os_str().len())
                .and_then(|n| n.checked_add(1))
                .ok_or_else(invalid)?;
        }
        let encoded = units.checked_mul(2).ok_or_else(invalid)?.min(limit);
        queued.checked_add(encoded).ok_or_else(invalid)
    }
}

/// A DROPFILES header followed by double-NUL-terminated UTF-16 paths. No filesystem access.
pub(crate) fn build(paths: Paths, policy: &CapturePolicy) -> Result<Box<ClipItem>> {
    if policy.format_kind(FORMAT) != Some(FormatKind::Files) {
        return Err(Error::Invalid(i18n::files_disabled()));
    }
    if paths.0.is_empty() {
        return Err(Error::Invalid(i18n::files_empty()));
    }
    let limit = policy.max_format_bytes.min(policy.max_total_bytes);
    let mut data = Zeroizing::new(vec![0; 20]);
    data[0] = 20; // pFiles
    data[16] = 1; // fWide
    let mut file_paths = Zeroizing::new(Vec::new());
    for path in &paths.0 {
        if !path.is_absolute() {
            return Err(Error::Invalid(i18n::files_absolute()));
        }
        for unit in path.as_os_str().encode_wide().chain([0]) {
            if data.len() + 4 > limit {
                return Err(Error::Invalid(i18n::files_limit()));
            }
            data.extend_from_slice(&unit.to_le_bytes());
        }
        let name = path.to_string_lossy();
        if name.contains(['\0', '\r', '\n']) {
            return Err(Error::Invalid(i18n::files_invalid()));
        }
        file_paths.push(name.into_owned());
    }
    data.extend_from_slice(&[0, 0]);
    let now = Timestamp::now().as_millisecond();
    Ok(Box::new(ClipItem {
        primary_kind: FormatKind::Files,
        file_paths: std::mem::take(&mut *file_paths),
        formats: vec![ClipFormat {
            name: FORMAT.into(),
            win_format_id: standard_id(FORMAT),
            data: std::mem::take(&mut *data),
            priority: 0,
        }],
        created_at_ms: now,
        last_used_at_ms: now,
        ..Default::default()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(paths: Vec<PathBuf>, policy: &CapturePolicy) -> Result<Box<ClipItem>> {
        super::build(Paths(paths), policy)
    }

    #[test]
    fn unicode_paths_round_trip_without_opening_files() -> Result<()> {
        let names = [r"C:\合成🖼.png", r"\\example.invalid\share\no such file.txt"];
        let item = build(names.map(PathBuf::from).into(), &CapturePolicy::default())?;
        assert_eq!(item.file_paths, names);
        assert_eq!(item.formats.len(), 1);
        let format = &item.formats[0];
        assert_eq!(format.win_format_id, Some(15));
        assert!(format.data.ends_with(&[0; 4]));
        let mut parsed = ClipItem::default();
        clip_core::formats::describe(&mut parsed, &format.name, &format.data);
        assert_eq!(parsed.primary_kind, FormatKind::Files);
        assert_eq!(parsed.file_paths, names);
        Ok(())
    }

    #[test]
    fn policy_limits_include_the_header_and_both_terminators() -> Result<()> {
        let paths = || vec![PathBuf::from(r"C:\a")];
        let mut policy = CapturePolicy {
            max_total_bytes: 32,
            max_format_bytes: 32,
            ..Default::default()
        };
        assert_eq!(build(paths(), &policy)?.formats[0].data.len(), 32);
        policy.max_format_bytes = 31;
        assert!(build(paths(), &policy).is_err());
        policy.max_format_bytes = 32;
        policy.max_total_bytes = 31;
        assert!(build(paths(), &policy).is_err());
        policy.max_total_bytes = 32;
        policy.blocked_formats.push("cf_hdrop".into());
        assert!(build(paths(), &policy).is_err());
        Ok(())
    }

    #[test]
    fn invalid_paths_never_produce_partial_lists() {
        let policy = CapturePolicy::default();
        assert!(build(Vec::new(), &policy).is_err());
        for bad in ["", "relative", "C:\\file\0fake", "C:\\a\nb"] {
            assert!(build(vec![r"C:\good".into(), bad.into()], &policy).is_err());
        }
    }
}
