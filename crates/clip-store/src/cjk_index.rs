//! Non-ASCII single scalars and adjacent pairs, confined to each searchable column.
//! A reader owns its postings. A disposable, authenticated image avoids another full
//! scan in a short-lived CLI. It holds opaque term IDs and row deltas, never text.
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Write},
    path::Path,
};

use clip_core::query::{Query, Term};
use rusqlite::{Connection, types::ValueRef};

use crate::{Reader, Result};

const IMAGE: &str = ".short-terms-v2";
const LIMIT: usize = 4 * 1024 * 1024;
// Leave room for allocator rounding, temporary IO buffers and the bounded SQL list.
// Charge both sets of map nodes while converting scalars to opaque IDs.
const BUDGET: usize = LIMIT - 512 * 1024;
const ENTRY: usize = 384;
const MAX_IDS: usize = 512;

type Token = [u8; 32];
type Index = BTreeMap<Token, Posting>;

/// SQLite data_version is local to one connection. The independent image key must
/// change transactionally, including after external writes and on divergent restores.
pub(super) fn install(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS short_terms (
            id INTEGER PRIMARY KEY CHECK(id=1), token BLOB NOT NULL
         );
         INSERT OR REPLACE INTO short_terms VALUES (1, randomblob(32));
         CREATE TRIGGER IF NOT EXISTS short_terms_ai AFTER INSERT ON clips BEGIN
            UPDATE short_terms SET token=randomblob(32);
         END;
         CREATE TRIGGER IF NOT EXISTS short_terms_ad AFTER DELETE ON clips BEGIN
            UPDATE short_terms SET token=randomblob(32);
         END;
         CREATE TRIGGER IF NOT EXISTS short_terms_au AFTER UPDATE OF
            id,preview_text,index_text,ocr_text,file_paths,note,quick_paste_key,source_app ON clips BEGIN
            UPDATE short_terms SET token=randomblob(32);
         END;",
    )?;
    Ok(())
}

#[derive(Default)]
pub(super) struct Cache {
    revision: Option<i64>,
    key: Option<Token>,
    index: Option<Index>,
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
        let key: Token =
            db.query_row("SELECT token FROM short_terms WHERE id=1", [], |r| r.get(0))?;
        if self.key != Some(key) {
            self.index = None;
            let path = dir.join(IMAGE);
            self.index = if let Some(index) = load(&path, &key) {
                Some(index)
            } else {
                let index = build(db, &key)?;
                if let Some(map) = &index {
                    // A read-only profile or a concurrent publisher needs no special handling.
                    let _ = save(dir, &key, map);
                }
                index
            };
            self.key = Some(key);
        }
        Ok(self.index.as_ref().map(|index| (index, key)))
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
    Some(gram(a, b))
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
    let mut stmt = db.prepare(
        "SELECT id,search_body,ocr_text,file_paths,note,quick_paste_key,source_app
         FROM clips ORDER BY id",
    )?;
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
            bytes <= BUDGET
        };
        for column in 1..=6 {
            let field = match row.get_ref(column)? {
                ValueRef::Null => continue,
                ValueRef::Text(text) => text,
                _ => return Ok(None),
            };
            let Ok(text) = std::str::from_utf8(field) else {
                return Ok(None);
            };
            let mut previous = None;
            // SQLite LIKE stops at embedded NUL. A pair must not span two fields.
            for c in text.chars().take_while(|&c| c != '\0') {
                if !c.is_ascii() && !add(gram(c, '\0')) {
                    return Ok(None);
                }
                if let Some(p) = previous
                    && (!c.is_ascii() || !char::is_ascii(&p))
                    && !add(gram(p, c))
                {
                    return Ok(None);
                }
                previous = Some(c);
            }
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

// Only the randomly rotated SQLite key can authenticate an image for this snapshot.
// Stream entries to avoid retaining another copy of the index in memory.
fn save(dir: &Path, key: &Token, index: &Index) -> io::Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let mut out = BufWriter::new(&mut tmp);
    let mut mac = blake3::Hasher::new_keyed(key);
    let mut append = |bytes: &[u8]| -> io::Result<()> {
        mac.update(bytes);
        out.write_all(bytes)
    };
    append(&(index.len() as u32).to_le_bytes())?;
    for (term, list) in index {
        append(term)?;
        append(&list.count.to_le_bytes())?;
        append(&(list.deltas.len() as u32).to_le_bytes())?;
        append(&list.deltas)?;
    }
    out.write_all(mac.finalize().as_bytes())?;
    out.flush()?;
    drop(out);
    tmp.persist(dir.join(IMAGE))?;
    Ok(())
}

fn load(path: &Path, key: &Token) -> Option<Index> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > LIMIT as u64 {
        return None;
    }
    let mut input = BufReader::new(File::open(path).ok()?);
    let mut mac = blake3::Hasher::new_keyed(key);
    let mut read = |buf: &mut [u8]| {
        input.read_exact(buf).ok()?;
        mac.update(buf);
        Some(())
    };
    let mut number = [0; 4];
    read(&mut number)?;
    let len = u32::from_le_bytes(number) as usize;
    let mut remaining = BUDGET.checked_sub(len.checked_mul(ENTRY)?)?;
    let mut map = Index::new();
    for _ in 0..len {
        let mut term = [0; 32];
        read(&mut term)?;
        read(&mut number)?;
        let count = u32::from_le_bytes(number);
        read(&mut number)?;
        let size = u32::from_le_bytes(number) as usize;
        remaining = remaining.checked_sub(size)?;
        let mut deltas = vec![0; size];
        read(&mut deltas)?;
        map.insert(
            term,
            Posting {
                count,
                deltas,
                ..Posting::default()
            },
        );
    }
    let mut tag = [0; 32];
    input.read_exact(&mut tag).ok()?;
    (mac.finalize() == blake3::Hash::from_bytes(tag) && map.len() == len).then_some(map)
}

impl Reader {
    /// The index includes all six columns. A lone unqualified literal is exact and
    /// needs no SQL ranking or materialization for its count.
    pub(super) fn short_count(&self, query: &Query) -> Result<Option<usize>> {
        let [literal @ Term::Text(_)] = query.terms.as_slice() else {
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
            return Ok(None);
        };
        Ok(Some(
            index
                .get(&token(&key, code))
                .map_or(0, |list| list.count as usize),
        ))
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
            return Ok(None);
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
mod tests {
    use super::*;
    use crate::{Scope, Store};

    #[test]
    fn indexed_pages_and_totals_agree_with_like_under_every_filter() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        store.db.execute_batch(
            "INSERT INTO groups(id,name,created_at_ms) VALUES (1,'研发组',0),(2,'文档组',0);
             WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<127)
             INSERT INTO clips(content_hash,primary_kind,group_id,created_at_ms,last_used_at_ms,
               is_sticky,sticky_order,dont_auto_delete,preview_text,index_text,ocr_text,file_paths,note,
               quick_paste_key,source_app)
             SELECT 'hash',CASE WHEN x%5=0 THEN 'image' ELSE 'text' END, 1+x%2, x, x%9,
                x%2,x%7,x%3=0,
                CASE x%3 WHEN 0 THEN 'fn 中文测试' WHEN 1 THEN 'https://example.com/文组' ELSE '中%文_!' END,
                CASE WHEN x%8=0 THEN '分离标题 甲A' END,
                CASE WHEN x%4=0 THEN '中文' WHEN x%4=1 THEN '甲' || char(0) || '乙' ELSE '' END,
                CASE WHEN x%9=0 THEN '文_.txt' ELSE '' END,
                CASE WHEN x%7=1 THEN '黄甲' ELSE '乙' END,
                CASE WHEN x%11=0 THEN '中A' END,CASE WHEN x%3=1 THEN '文档' ELSE 'Code.exe' END
             FROM n",
        )?;
        let fast = store.reader()?;
        let reference = store.reader()?;
        // Pin the slow reader to the exact over-budget code path for this snapshot.
        let warm = Query::parse("中文").unwrap();
        assert!(reference.short_count(&warm)?.is_some());
        reference.cjk.borrow_mut().index = None;
        assert!(reference.short_count(&warm)?.is_none());
        for text in [
            "中文",
            "甲",
            "文_",
            "中%",
            "中a",
            "甲A",
            "甲乙",
            "中文 乙",
            "中 甲",
            "中 文组",
            "中文 pin:true",
            "中文 keep:true",
            "中文 type:img",
            "中文 type:code",
            "文 type:link",
            "中文 group:组",
            "文 group:研发",
            "文 app:code",
            "app:文档",
            "ocr:中文",
            "alias:中a",
            "note:黄甲",
            "file:文_",
            "文 note:乙 pin:false",
            "中文测试 乙",
            "文 \"%\"",
            "文 _",
        ] {
            let q = Query::parse(text).unwrap();
            for scope in [
                Scope::default(),
                Scope {
                    group: Some(1),
                    alias: None,
                },
                Scope {
                    group: None,
                    alias: Some("中a".into()),
                },
            ] {
                assert_eq!(
                    fast.count_in(&q, &scope)?,
                    reference.count_in(&q, &scope)?,
                    "{text} {scope:?}"
                );
                for offset in [0, 2, 16, 126] {
                    assert_eq!(
                        fast.ids_in(&q, &scope, offset, 4)?,
                        reference.ids_in(&q, &scope, offset, 4)?,
                        "{text} {scope:?}@{offset}"
                    );
                    if scope == Scope::default() {
                        assert_eq!(
                            fast.count_page(&q, offset, 4)?,
                            reference.count_page(&q, offset, 4)?,
                            "{text}@{offset}"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn mutation_token_and_wal_snapshot_stay_in_sync() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let query = Query::parse("中").unwrap();
        let reader = store.reader()?;
        let count = || reader.count_in(&query, &Scope::default());
        assert_eq!(count()?, 0);
        store.db.execute_batch("INSERT INTO clips(content_hash,primary_kind,created_at_ms,last_used_at_ms,preview_text) VALUES ('a','text',0,0,'中')")?;
        assert_eq!(count()?, 1);
        let writer = Connection::open(dir.path().join("history.db"))?;
        writer.execute_batch("BEGIN; UPDATE clips SET preview_text='别'; ROLLBACK;")?;
        assert_eq!(count()?, 1);
        let tx = reader.db.unchecked_transaction()?;
        assert_eq!(count()?, 1);
        writer.execute_batch("UPDATE clips SET preview_text='别'")?;
        assert_eq!(count()?, 1);
        tx.commit()?;
        assert_eq!(count()?, 0);
        for column in [
            "index_text",
            "note",
            "ocr_text",
            "quick_paste_key",
            "source_app",
            "file_paths",
        ] {
            writer.execute(&format!("UPDATE clips SET {column}='中'"), [])?;
            assert_eq!(count()?, 1, "{column}");
            writer.execute(&format!("UPDATE clips SET {column}=''"), [])?;
            assert_eq!(count()?, 0, "{column}");
        }
        writer.execute_batch("UPDATE clips SET note='中'; DELETE FROM clips;")?;
        assert_eq!(count()?, 0);
        Ok(())
    }

    #[test]
    fn warm_image_rejects_corruption_and_foreign_profiles() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let other = tempfile::tempdir()?;
        let source = Store::open(dir.path())?;
        let empty = Store::open(other.path())?;
        let query = Query::parse("可见").unwrap();
        source.db.execute_batch("INSERT INTO clips(content_hash,primary_kind,created_at_ms,last_used_at_ms,preview_text) VALUES ('a','text',0,0,'可见')")?;
        assert_eq!(source.reader()?.short_count(&query)?, Some(1));
        let path = dir.path().join(IMAGE);
        let mut image = fs::read(&path)?;
        assert!(
            !image
                .windows("可见".len())
                .any(|window| window == "可见".as_bytes())
        );
        fs::write(other.path().join(IMAGE), &image)?;
        assert_eq!(empty.reader()?.short_count(&query)?, Some(0));
        image[4] ^= 1;
        fs::write(&path, image)?;
        assert_eq!(source.reader()?.short_count(&query)?, Some(1));
        fs::write(&path, u32::MAX.to_le_bytes())?;
        assert_eq!(source.reader()?.short_count(&query)?, Some(1));
        assert_eq!(
            source.reader()?.ids_in(&query, &Scope::default(), 0, 1)?,
            [1]
        );
        Ok(())
    }

    #[test]
    fn oversized_ids_and_high_cardinality_keep_sqlite_semantics() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let query = Query::parse("中").unwrap();
        store.db.execute_batch("INSERT INTO clips(id,content_hash,primary_kind,created_at_ms,last_used_at_ms,preview_text) VALUES (4294967297,'a','text',0,0,'中')")?;
        let reader = store.reader()?;
        assert_eq!(reader.short_count(&query)?, None);
        assert_eq!(
            reader.ids_in(&query, &Scope::default(), 0, 1)?,
            [4294967297]
        );
        let value: String = (0x4e00..0x8200).filter_map(char::from_u32).collect();
        store
            .db
            .execute("UPDATE clips SET id=1, preview_text=?", [value])?;
        assert_eq!(reader.short_count(&query)?, None);
        assert_eq!(reader.count_in(&query, &Scope::default())?, 1);
        Ok(())
    }

    #[test]
    fn positive_deltas_and_repeated_strides_round_trip() {
        let mut ids = (1..=800)
            .chain((900..=10_000).step_by(137))
            .collect::<Vec<u32>>();
        ids.extend([
            10_002,
            10_003,
            10_004,
            10_005,
            100_000_000,
            200_000_000,
            u32::MAX,
        ]);
        let mut list = Posting::default();
        for &id in &ids {
            list.push(id);
            list.push(id);
        }
        assert_eq!(list.count as usize, ids.len());
        assert!(list.ids().eq(ids));
        assert!(list.deltas.len() < 64);
    }

    #[test]
    fn hundred_thousand_rows_fit_budget_with_spare_capacity() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE clips (id INTEGER PRIMARY KEY, search_body TEXT, ocr_text TEXT, file_paths TEXT, note TEXT, quick_paste_key TEXT, source_app TEXT);
             WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<100000)
             INSERT INTO clips SELECT x,
             (CASE x%4 WHEN 0 THEN '剪贴板中文检索测试' WHEN 1 THEN 'SQLite 全文搜索文档' WHEN 2 THEN '季度报表与项目预算' ELSE 'cargo build --release' END) || ' #' || x || ' · 123456789',
             CASE WHEN x%7=0 THEN '截图识别 编译报错 '||x ELSE '' END,
             CASE WHEN x%5=0 THEN 'C:\\项目\\src\\模块'||x||'.rs' ELSE '' END,
             CASE WHEN x%11=0 THEN '待复核' ELSE '' END,
             CASE WHEN x%11=0 THEN 'bench-'||x END,'Code.exe'
             FROM n",
        )?;
        let key = [1; 32];
        let map = build(&db, &key)?.unwrap();
        let charge: usize = map.values().map(|p| p.deltas.capacity() + ENTRY).sum();
        eprintln!(
            "100k rows: {} indexed grams, {charge} bytes charged including capacity + map allowance",
            map.len()
        );
        assert!(charge <= BUDGET);
        let list = &map[&token(&key, gram('中', '文'))];
        assert_eq!(list.count, 25000);
        assert!(list.ids().eq((4..=100000).step_by(4)));
        Ok(())
    }
}
