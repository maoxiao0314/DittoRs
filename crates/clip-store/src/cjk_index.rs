//! Non-ASCII single scalars and adjacent pairs, confined to each searchable column.
//! Writers refresh a disposable authenticated image before returning. Readers can
//! recover from a missing image, a failed publication, or a foreign writer. Only
//! keyed term identifiers and compressed row deltas are stored outside SQLite.
mod disk;
mod update;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufReader, BufWriter, Read, Write},
    path::Path,
};
pub(super) use update::{Cached, commit, commit_cached, prepare, prepare_cached};

use clip_core::query::{Query, Term};
use rusqlite::{Connection, types::ValueRef};

use crate::{Reader, Result};

pub(super) const IMAGE: &str = ".short-terms-v2";
// Older images contain only the six-field union. Reject them before reading
// or patching, otherwise a missing OCR posting could be mistaken for zero hits.
const MAGIC: &[u8; 8] = b"DTST\x03\0\0\0";
// A pair of Unicode scalars uses at most 21 bits in each 32-bit half.
const OCR: u64 = 1 << 63;
const LIMIT: usize = 4 * 1024 * 1024;
// Leave room for allocator rounding, temporary IO buffers and the bounded SQL list.
// Charge both sets of map nodes while converting scalars to opaque IDs.
const BUDGET: usize = LIMIT - 512 * 1024;
const ENTRY: usize = 384;
const MAX_IDS: usize = 512;

type Token = [u8; 32];
type Index = BTreeMap<Token, Posting>;

// Keep the Route A token as the transactional revision. Unlike data_version this
// value is shared across processes and diverges on independent restored copies.
// The stable, profile-local MAC key never leaves the database.
#[derive(Clone, Copy, Eq, PartialEq)]
struct Snapshot {
    profile: Token,
    revision: Token,
}

fn snapshot(db: &Connection) -> Result<(Snapshot, Option<Token>, bool)> {
    Ok(db.query_row(
        "SELECT p.secret, s.token, p.published, p.disabled FROM short_profile p
         JOIN short_terms s ON s.id=p.id WHERE p.id=1",
        [],
        |r| {
            Ok((
                Snapshot {
                    profile: r.get(0)?,
                    revision: r.get(1)?,
                },
                r.get(2)?,
                r.get(3)?,
            ))
        },
    )?)
}

pub(super) fn installed(db: &Connection) -> Result<bool> {
    let complete: bool = db.query_row(
        "SELECT count(*)=8 FROM sqlite_schema WHERE
         (type='table' AND name IN ('short_terms','short_profile','short_dirty','short_spill','short_sizes')) OR
         (type='trigger' AND tbl_name='clips' AND name IN ('short_terms_ai','short_terms_ad','short_terms_au'))",
        [], |r|r.get(0)
    )?;
    Ok(complete
        && db
            .prepare(
                "SELECT 1 FROM short_terms s JOIN short_profile p ON s.id=p.id JOIN short_spill d ON s.id=d.id
         WHERE s.id=1 AND length(s.token)=32 AND length(p.secret)=32
         AND (d.revision IS NULL OR EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='short_disk'))",
            )?
            .exists([])?)
}

pub(super) fn install(db: &Connection) -> Result<()> {
    db.execute_batch(include_str!("cjk_index/install.sql"))?;
    Ok(())
}

#[derive(Default)]
pub(super) struct Cache {
    revision: Option<i64>,
    key: Option<Snapshot>,
    index: Option<Index>,
    disk: Option<Token>,
}

impl Cache {
    pub(super) fn observe(&mut self, revision: i64) {
        if self.revision != Some(revision) {
            self.revision = Some(revision);
            self.key = None;
            self.index = None;
        }
    }

    fn get(&mut self, db: &Connection, dir: &Path) -> Result<Option<(&Index, Token)>> {
        let revision = db.query_row("PRAGMA data_version", [], |r| r.get(0))?;
        self.observe(revision);
        let (key, _, disabled) = snapshot(db)?;
        if self.key != Some(key) {
            self.index = None;
            self.disk = None;
            if disabled {
                if disk::revision(db)? == Some(key.revision) {
                    self.disk = Some(key.profile);
                }
            } else {
                self.index = if let Some(index) = load(&dir.join(IMAGE), &key) {
                    Some(index)
                } else {
                    let index = build(db, &key.profile)?;
                    if let Some(map) = &index {
                        // The revision also protects against a late publisher on a different WAL snapshot.
                        let _ = save(dir, &key, map);
                    }
                    index
                };
            }
            self.key = Some(key);
        }
        Ok(self.index.as_ref().map(|index| (index, key.profile)))
    }
}

fn gram(a: char, b: char) -> u64 {
    (u64::from(a.to_ascii_lowercase()) << 32) | u64::from(b.to_ascii_lowercase())
}

fn term(term: &Term) -> Option<u64> {
    let text = match term {
        Term::Text(s)
        | Term::Note(s)
        | Term::Ocr(s)
        | Term::Alias(s)
        | Term::App(s)
        | Term::File(s) => s,
        _ => return None,
    };
    let mut chars = text.chars();
    let a = chars.next()?;
    let b = chars.next().unwrap_or_default();
    if chars.next().is_some() || text.is_ascii() || text.contains('\0') {
        return None;
    }
    let code = gram(a, b);
    Some(if matches!(term, Term::Ocr(_)) {
        code | OCR
    } else {
        code
    })
}

fn token(key: &Token, code: u64) -> Token {
    *blake3::keyed_hash(key, &code.to_le_bytes()).as_bytes()
}

#[derive(Default)]
struct Posting {
    last: u32,
    step: u32,
    run: u8,
    count: u32,
    deltas: Vec<u8>,
}

impl Posting {
    fn push(&mut self, id: u32) -> usize {
        if id == self.last {
            return 0;
        }
        let mut delta = id - self.last;
        self.last = id;
        self.count += 1;
        let before = self.deltas.capacity();
        if before - self.deltas.len() < 5 && before >= 1024 {
            self.deltas.reserve_exact(1024);
        }
        // Positive unsigned deltas leave zero available as a repeat marker.
        // Common terms in adjacent clips, including repeated strides, then cost
        // two bytes per 255 further matches. No temporary expansion on lookup.
        if delta == self.step {
            if self.run == 0 || self.run == u8::MAX {
                self.run = 1;
                self.deltas.extend_from_slice(&[0, 1]);
            } else if let Some(n) = self.deltas.last_mut() {
                self.run += 1;
                *n = self.run;
            }
        } else {
            self.step = delta;
            self.run = 0;
            while delta >= 128 {
                self.deltas.push(delta as u8 | 128);
                delta >>= 7;
            }
            self.deltas.push(delta as u8);
        }
        self.deltas.capacity() - before
    }

    fn ids(&self) -> impl Iterator<Item = u32> + '_ {
        let mut bytes = self.deltas.iter();
        let mut id = 0u32;
        let mut step = 0u32;
        let mut remaining = 0u8;
        std::iter::from_fn(move || {
            if remaining == 0 {
                let mut byte = *bytes.next()?;
                if byte == 0 {
                    remaining = *bytes.next()?;
                } else {
                    step = u32::from(byte & 127);
                    let mut shift = 7;
                    while byte >= 128 {
                        byte = *bytes.next()?;
                        step |= u32::from(byte & 127).checked_shl(shift)?;
                        shift += 7;
                    }
                    remaining = 1;
                }
            }
            remaining = remaining.checked_sub(1)?;
            id = id.checked_add(step)?;
            Some(id)
        })
    }
}

fn build(db: &Connection, key: &Token) -> Result<Option<Index>> {
    #[cfg(test)]
    tests::REBUILDS.update(|n| n + 1);
    scan(db, key, "FROM clips c ORDER BY c.id", BUDGET)
}

fn visit(row: &rusqlite::Row<'_>, add: &mut impl FnMut(u64, bool) -> bool) -> Result<bool> {
    for column in 1..=6 {
        let field = match row.get_ref(column)? {
            ValueRef::Null => continue,
            ValueRef::Text(text) => text,
            _ => return Ok(false),
        };
        let Ok(text) = std::str::from_utf8(field) else {
            return Ok(false);
        };
        let mut previous = None;
        // SQLite LIKE stops at embedded NUL. A pair must not span two fields.
        for c in text.chars().take_while(|&c| c != '\0') {
            if !c.is_ascii() && !add(gram(c, '\0'), column == 2) {
                return Ok(false);
            }
            if let Some(p) = previous
                && (!c.is_ascii() || !char::is_ascii(&p))
                && !add(gram(p, c), column == 2)
            {
                return Ok(false);
            }
            previous = Some(c);
        }
    }
    Ok(true)
}

fn scan(db: &Connection, key: &Token, source: &str, budget: usize) -> Result<Option<Index>> {
    let mut stmt = db.prepare(&format!(
        "SELECT c.id,search_body,ocr_text,file_paths,note,quick_paste_key,source_app {source}"
    ))?;
    let mut rows = stmt.query([])?;
    let mut postings = BTreeMap::<u64, Posting>::new();
    let mut bytes = 0;
    while let Some(row) = rows.next()? {
        let Ok(id @ 1..) = u32::try_from(row.get::<_, i64>(0)?) else {
            return Ok(None);
        };
        let mut add = |code| {
            let list = postings.entry(code).or_insert_with(|| {
                bytes += ENTRY;
                Posting::default()
            });
            bytes += list.push(id);
            bytes <= budget
        };
        if !visit(row, &mut |code, ocr| add(code) && (!ocr || add(code | OCR)))? {
            return Ok(None);
        }
    }
    let mut index = Index::new();
    for (code, list) in postings {
        if index.insert(token(key, code), list).is_some() {
            return Ok(None);
        }
    }
    Ok(Some(index))
}

// Stream entries to avoid retaining another copy of the index in memory.
fn save(dir: &Path, key: &Snapshot, index: &Index) -> io::Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let mut out = BufWriter::with_capacity(64 * 1024, &mut tmp);
    let mut mac = blake3::Hasher::new_keyed(&key.profile);
    let mut append = |bytes: &[u8]| -> io::Result<()> {
        mac.update(bytes);
        out.write_all(bytes)
    };
    append(MAGIC)?;
    append(&key.revision)?;
    append(&(index.len() as u32).to_le_bytes())?;
    for (term, list) in index {
        append(term)?;
        append(&list.last.to_le_bytes())?;
        append(&list.count.to_le_bytes())?;
        append(&(list.deltas.len() as u32).to_le_bytes())?;
        append(&list.deltas)?;
    }
    out.write_all(mac.finalize().as_bytes())?;
    out.flush()?;
    drop(out);
    let dest = dir.join(IMAGE);
    #[cfg(windows)]
    {
        let mut temp = tmp.into_temp_path();
        for attempt in 0..4 {
            match temp.persist(&dest) {
                Ok(_) => return Ok(()),
                Err(err) if attempt < 3 && err.error.kind() == io::ErrorKind::PermissionDenied => {
                    temp = err.path;
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(err) => return Err(err.error),
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        tmp.persist(dest)?;
        Ok(())
    }
}

#[cfg(not(windows))]
fn open_image(path: &Path) -> Option<BufReader<File>> {
    // Reject special files before open, which can block on a FIFO.
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT as u64 {
        return None;
    }
    let capacity = meta.len().clamp(8192, 128 * 1024) as usize;
    Some(BufReader::with_capacity(capacity, File::open(path).ok()?))
}

#[cfg(windows)]
fn open_image(path: &Path) -> Option<BufReader<File>> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    // Inspect the same handle we read. A path-based metadata check would open
    // the file twice and could race a replacement between those opens.
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || meta.len() > LIMIT as u64
    {
        return None;
    }
    // Amortize small reads within the IO allowance reserved by BUDGET.
    let capacity = meta.len().clamp(8192, 128 * 1024) as usize;
    Some(BufReader::with_capacity(capacity, file))
}

fn load(path: &Path, key: &Snapshot) -> Option<Index> {
    let mut input = open_image(path)?;
    let mut mac = blake3::Hasher::new_keyed(&key.profile);
    let mut read = |buf: &mut [u8]| {
        input.read_exact(buf).ok()?;
        mac.update(buf);
        Some(())
    };
    let mut magic = [0; 8];
    let mut revision = [0; 32];
    read(&mut magic)?;
    read(&mut revision)?;
    if magic != *MAGIC || revision != key.revision {
        return None;
    }
    let mut number = [0; 4];
    read(&mut number)?;
    let len = u32::from_le_bytes(number) as usize;
    let mut remaining = BUDGET.checked_sub(len.checked_mul(ENTRY)?)?;
    let mut map = Index::new();
    for _ in 0..len {
        // Batch the fixed header into a single buffered read and MAC update.
        let mut header = [0; 44];
        read(&mut header)?;
        let term = header[..32].try_into().ok()?;
        let last = u32::from_le_bytes(header[32..36].try_into().ok()?);
        let count = u32::from_le_bytes(header[36..40].try_into().ok()?);
        let size = u32::from_le_bytes(header[40..].try_into().ok()?) as usize;
        remaining = remaining.checked_sub(size)?;
        let mut deltas = vec![0; size];
        read(&mut deltas)?;
        map.insert(
            term,
            Posting {
                last,
                count,
                deltas,
                ..Posting::default()
            },
        );
    }
    let mut tag = [0; 32];
    input.read_exact(&mut tag).ok()?;
    if input.read(&mut [0]).ok()? != 0 {
        return None;
    }
    (mac.finalize() == blake3::Hash::from_bytes(tag) && map.len() == len).then_some(map)
}

impl Reader {
    /// The image has exact postings for the six-field union and for OCR alone.
    pub(super) fn short_count(&self, query: &Query) -> Result<Option<usize>> {
        self.short_count_to(query, usize::MAX)
    }

    pub(super) fn short_count_to(&self, query: &Query, end: usize) -> Result<Option<usize>> {
        let [literal @ (Term::Text(_) | Term::Ocr(_))] = query.terms.as_slice() else {
            return Ok(None);
        };
        let Some(code) = term(literal) else {
            return Ok(None);
        };
        let Some(dir) = self.blobs.parent() else {
            return Ok(None);
        };
        let mut cache = self.cjk.borrow_mut();
        let Some((index, key)) = cache.get(&self.db, dir)? else {
            return match cache.disk {
                // Existing spill documents only contain the union. Field-specific
                // counts must still verify candidates against SQLite.
                Some(key) if matches!(literal, Term::Text(_)) => {
                    disk::count(&self.db, &key, code, end)
                }
                _ => Ok(None),
            };
        };
        Ok(Some(
            index
                .get(&token(&key, code))
                .map_or(0, |list| list.count as usize),
        ))
    }

    /// Decode the exact sorted ID list for an unqualified 1–2 char non-ASCII literal
    /// from the in-memory index, even when cardinality exceeds `MAX_IDS`, so callers
    /// can intersect it against a covering partial index without touching `clips`.
    pub(super) fn short_exact_ids(
        &self,
        literal: &Term,
        remaining: usize,
    ) -> Result<Option<Vec<u32>>> {
        if !matches!(literal, Term::Text(_)) {
            return Ok(None);
        }
        let Some(code) = term(literal) else {
            return Ok(None);
        };
        let Some(dir) = self.blobs.parent() else {
            return Ok(None);
        };
        let mut cache = self.cjk.borrow_mut();
        let Some((index, key)) = cache.get(&self.db, dir)? else {
            return Ok(None);
        };
        let Some(list) = index.get(&token(&key, code)) else {
            return Ok(Some(Vec::new()));
        };
        if list.count as usize > remaining {
            return Ok(None);
        }
        let mut ids = Vec::with_capacity(list.count as usize);
        ids.extend(list.ids());
        Ok(Some(ids))
    }

    /// Use indexed row lookups for sparse intersections. For dense pages the
    /// display-order index and LIMIT avoid sorting thousands of matching rows.
    pub(super) fn short_candidates(&self, query: &Query) -> Result<Option<Vec<u32>>> {
        let mut codes = query.terms.iter().filter_map(term).take(16).peekable();
        if codes.peek().is_none() {
            return Ok(None);
        }
        let Some(dir) = self.blobs.parent() else {
            return Ok(None);
        };
        let mut cache = self.cjk.borrow_mut();
        let Some((index, key)) = cache.get(&self.db, dir)? else {
            return match cache.disk {
                Some(key) => disk::candidates(&self.db, &key, codes.map(|code| code & !OCR)),
                None => Ok(None),
            };
        };
        let mut lists = Vec::new();
        for code in codes {
            let Some(list) = index.get(&token(&key, code)) else {
                return Ok(Some(Vec::new()));
            };
            lists.push(list);
        }
        lists.sort_unstable_by_key(|p| p.count);
        let Some((first, rest)) = lists.split_first() else {
            return Ok(None);
        };
        if rest.is_empty() && first.count as usize > MAX_IDS {
            return Ok(None);
        }
        let mut others = rest.iter().map(|p| p.ids().peekable()).collect::<Vec<_>>();
        let mut ids = Vec::new();
        'candidate: for id in first.ids() {
            for other in &mut others {
                while other.next_if(|&next| next < id).is_some() {}
                if other.peek() != Some(&id) {
                    continue 'candidate;
                }
            }
            if ids.len() == MAX_IDS {
                return Ok(None);
            }
            ids.push(id);
        }
        Ok(Some(ids))
    }
}

#[cfg(test)]
mod tests;
