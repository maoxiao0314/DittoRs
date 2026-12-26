CREATE TABLE IF NOT EXISTS groups (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    parent_id       INTEGER NULL REFERENCES groups(id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    sort_order      REAL NOT NULL DEFAULT 0,
    color           TEXT NULL,
    hotkey          TEXT NULL,
    created_at_ms   INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_groups_parent ON groups(parent_id);

-- Preserve the original Ditto hierarchy in import_map while allowing local edits.
CREATE TABLE IF NOT EXISTS moved_groups (
    group_id INTEGER PRIMARY KEY REFERENCES groups(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS blobs (
    hash            TEXT PRIMARY KEY,          -- BLAKE3 hex (64 chars)
    raw_size        INTEGER NOT NULL,
    stored_size     INTEGER NOT NULL,
    compression     TEXT NOT NULL DEFAULT 'zstd', -- 'raw' | 'zstd' | 'webp'
    mime_hint       TEXT NULL,
    pack_id         INTEGER,
    pack_offset     INTEGER,
    ref_count       INTEGER NOT NULL DEFAULT 0,
    created_at_ms   INTEGER NOT NULL,
    CHECK ((pack_id IS NULL AND pack_offset IS NULL) OR
           (pack_id IS NOT NULL AND pack_id > 0 AND pack_offset IS NOT NULL AND pack_offset >= 0))
);

CREATE TABLE IF NOT EXISTS clips (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    group_id          INTEGER NULL REFERENCES groups(id) ON DELETE SET NULL,
    -- Combined BLAKE3. Hex for CAS formats, binary for canonical inline CF_UNICODETEXT.
    content_hash      TEXT NOT NULL,
    primary_kind      TEXT NOT NULL,           -- 'text'|'html'|'rtf'|'image'|'files'|'custom'
    preview_text      TEXT NOT NULL DEFAULT '',-- 列表摘要最多 2,000 字符
    index_text        TEXT,                    -- 仅在索引正文与摘要不同时存储
    search_body       TEXT GENERATED ALWAYS AS (coalesce(index_text,preview_text)) VIRTUAL,
    ocr_text          TEXT NOT NULL DEFAULT '',-- WinRT OCR 异步回写文本
    file_paths        TEXT NOT NULL DEFAULT '',-- CF_HDROP 文件路径换行拼接，供按文件名检索
    note              TEXT NOT NULL DEFAULT '',
    quick_paste_key   TEXT NULL,               -- 兼容 Ditto QuickPasteText
    source_app        TEXT NULL,               -- 如 'Code.exe'
    source_title      TEXT NULL,
    image_width       INTEGER NULL,
    image_height      INTEGER NULL,
    thumbnail_hash    TEXT NULL REFERENCES blobs(hash),
    total_bytes       INTEGER NOT NULL DEFAULT 0,
    is_sticky         INTEGER NOT NULL DEFAULT 0,
    sticky_order      REAL NOT NULL DEFAULT 0,
    dont_auto_delete  INTEGER NOT NULL DEFAULT 0,
    custom_hotkey     TEXT NULL,
    paste_count       INTEGER NOT NULL DEFAULT 0,
    created_at_ms     INTEGER NOT NULL,
    last_used_at_ms   INTEGER NOT NULL,
    flags             INTEGER NOT NULL DEFAULT -1
);

CREATE INDEX IF NOT EXISTS idx_clips_order
    ON clips(group_id, is_sticky DESC, sticky_order DESC, last_used_at_ms DESC) WHERE group_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_clips_hash ON clips(content_hash) WHERE typeof(content_hash)='text';
CREATE INDEX IF NOT EXISTS idx_clips_quick_key ON clips(quick_paste_key) WHERE quick_paste_key IS NOT NULL;

-- Only live captures participate. Imported rows retain their source identity.
CREATE TABLE IF NOT EXISTS capture_keys (
    clip_id INTEGER PRIMARY KEY REFERENCES clips(id) ON DELETE CASCADE,
    fingerprint BLOB NOT NULL UNIQUE,
    captured_ms INTEGER NOT NULL
);

-- A later insert breaks the burst even if that clip is subsequently removed.
CREATE TABLE IF NOT EXISTS capture_head (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    clip_id INTEGER NOT NULL REFERENCES clips(id) ON DELETE CASCADE
);

CREATE TRIGGER IF NOT EXISTS clear_capture_head AFTER INSERT ON clips BEGIN
    DELETE FROM capture_head;
END;

CREATE TRIGGER IF NOT EXISTS forget_capture_head AFTER DELETE ON capture_keys BEGIN
    DELETE FROM capture_head WHERE clip_id = old.clip_id;
END;

CREATE TRIGGER IF NOT EXISTS invalidate_capture_key AFTER UPDATE OF content_hash ON clips
WHEN new.content_hash <> old.content_hash BEGIN
    DELETE FROM capture_keys WHERE clip_id = new.id;
END;

CREATE TABLE IF NOT EXISTS clip_formats (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    clip_id         INTEGER NOT NULL REFERENCES clips(id) ON DELETE CASCADE,
    format_name     TEXT NOT NULL,             -- 如 'CF_UNICODETEXT', 'HTML Format', 'CF_DIBV5'
    win_format_id   INTEGER NULL,              -- 标准剪贴板格式 ID（私有格式存 NULL，粘贴时动态注册）
    blob_hash       TEXT NOT NULL REFERENCES blobs(hash),
    raw_size        INTEGER NOT NULL,
    priority        INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_clip_formats_clip ON clip_formats(clip_id);
CREATE INDEX IF NOT EXISTS idx_clip_formats_blob ON clip_formats(blob_hash);
CREATE INDEX IF NOT EXISTS idx_clips_thumbnail ON clips(thumbnail_hash) WHERE thumbnail_hash IS NOT NULL;

-- FTS5 中文友好的 trigram 全文索引（<3 字符短查询由 clip-store 自动切换 LIKE）
CREATE VIRTUAL TABLE IF NOT EXISTS clips_fts USING fts5(
    search_body,
    ocr_text,
    file_paths,
    note,
    quick_paste_key,
    source_app,
    content='clips',
    content_rowid='id',
    columnsize=0,
    tokenize='trigram'
);

-- 触发器保持 clips 与 clips_fts 严格同步
CREATE TRIGGER IF NOT EXISTS clips_ai AFTER INSERT ON clips BEGIN
    INSERT INTO clips_fts(rowid, search_body, ocr_text, file_paths, note, quick_paste_key, source_app)
    VALUES (new.id, new.search_body, new.ocr_text, new.file_paths, new.note, new.quick_paste_key, new.source_app);
END;

CREATE TRIGGER IF NOT EXISTS clips_ad AFTER DELETE ON clips BEGIN
    INSERT INTO clips_fts(clips_fts, rowid, search_body, ocr_text, file_paths, note, quick_paste_key, source_app)
    VALUES ('delete', old.id, old.search_body, old.ocr_text, old.file_paths, old.note, old.quick_paste_key, old.source_app);
END;

CREATE TRIGGER IF NOT EXISTS clips_au AFTER UPDATE OF preview_text, index_text, ocr_text, file_paths, note, quick_paste_key, source_app ON clips BEGIN
    INSERT INTO clips_fts(clips_fts, rowid, search_body, ocr_text, file_paths, note, quick_paste_key, source_app)
    VALUES ('delete', old.id, old.search_body, old.ocr_text, old.file_paths, old.note, old.quick_paste_key, old.source_app);
    INSERT INTO clips_fts(rowid, search_body, ocr_text, file_paths, note, quick_paste_key, source_app)
    VALUES (new.id, new.search_body, new.ocr_text, new.file_paths, new.note, new.quick_paste_key, new.source_app);
END;

CREATE TRIGGER IF NOT EXISTS clips_flags_au AFTER UPDATE OF preview_text, primary_kind ON clips
WHEN (old.preview_text <> new.preview_text OR old.primary_kind <> new.primary_kind)
  AND (new.flags & 4) = (old.flags & 4) AND new.flags >= 0
BEGIN
    UPDATE clips SET flags = -1 WHERE id = new.id;
END;

-- Rowid is the implicit final key. Reverse iteration also breaks timestamp ties by descending id.
CREATE INDEX IF NOT EXISTS idx_clips_recent ON clips(is_sticky, sticky_order, last_used_at_ms);

CREATE TRIGGER IF NOT EXISTS formats_ai AFTER INSERT ON clip_formats BEGIN
    UPDATE blobs SET ref_count = ref_count + 1 WHERE hash = new.blob_hash;
END;
CREATE TRIGGER IF NOT EXISTS formats_ad AFTER DELETE ON clip_formats BEGIN
    UPDATE blobs SET ref_count = ref_count - 1 WHERE hash = old.blob_hash;
END;
CREATE TRIGGER IF NOT EXISTS formats_au AFTER UPDATE OF blob_hash ON clip_formats BEGIN
    UPDATE blobs SET ref_count = ref_count - 1 WHERE hash = old.blob_hash;
    UPDATE blobs SET ref_count = ref_count + 1 WHERE hash = new.blob_hash;
END;

CREATE TRIGGER IF NOT EXISTS thumbnail_ai AFTER INSERT ON clips WHEN new.thumbnail_hash IS NOT NULL BEGIN
    UPDATE blobs SET ref_count = ref_count + 1 WHERE hash = new.thumbnail_hash;
END;
CREATE TRIGGER IF NOT EXISTS thumbnail_ad AFTER DELETE ON clips WHEN old.thumbnail_hash IS NOT NULL BEGIN
    UPDATE blobs SET ref_count = ref_count - 1 WHERE hash = old.thumbnail_hash;
END;
CREATE TRIGGER IF NOT EXISTS thumbnail_au AFTER UPDATE OF thumbnail_hash ON clips BEGIN
    UPDATE blobs SET ref_count = ref_count - 1 WHERE hash = old.thumbnail_hash;
    UPDATE blobs SET ref_count = ref_count + 1 WHERE hash = new.thumbnail_hash;
END;

-- The source identity and its local row are committed together.
CREATE TABLE IF NOT EXISTS import_sources (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE
);
CREATE TABLE IF NOT EXISTS import_map (
    source INTEGER NOT NULL REFERENCES import_sources(id),
    original_id INTEGER NOT NULL,
    original_parent INTEGER,
    metadata TEXT NOT NULL,
    clip_id INTEGER REFERENCES clips(id) ON DELETE CASCADE,
    group_id INTEGER REFERENCES groups(id) ON DELETE CASCADE,
    PRIMARY KEY (source, original_id),
    CHECK ((clip_id IS NULL) <> (group_id IS NULL))
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS idx_import_clip ON import_map(clip_id) WHERE clip_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_import_group ON import_map(group_id) WHERE group_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_import_parent ON import_map(source,original_parent) WHERE group_id IS NOT NULL;

-- Large source text is archived separately from pasteable clipboard formats.
CREATE TABLE IF NOT EXISTS import_fields (
    source INTEGER NOT NULL,
    original_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    blob_hash TEXT NOT NULL REFERENCES blobs(hash),
    PRIMARY KEY (source, original_id, name),
    FOREIGN KEY (source,original_id) REFERENCES import_map(source,original_id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS idx_import_fields_blob ON import_fields(blob_hash);
CREATE TRIGGER IF NOT EXISTS import_fields_ai AFTER INSERT ON import_fields BEGIN
    UPDATE blobs SET ref_count = ref_count + 1 WHERE hash = new.blob_hash;
END;
CREATE TRIGGER IF NOT EXISTS import_fields_ad AFTER DELETE ON import_fields BEGIN
    UPDATE blobs SET ref_count = ref_count - 1 WHERE hash = old.blob_hash;
END;

CREATE INDEX IF NOT EXISTS idx_blobs_unused ON blobs(hash) WHERE ref_count = 0;
