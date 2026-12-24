-- Additive to schema v2. Keep the original token table and trigger names so a
-- Route A client can still supersede our revision when it imports a batch.
CREATE TABLE IF NOT EXISTS short_terms (
    id INTEGER PRIMARY KEY CHECK(id=1), token BLOB NOT NULL
);
INSERT OR REPLACE INTO short_terms VALUES (1, randomblob(32));
CREATE TABLE IF NOT EXISTS short_profile (
    id INTEGER PRIMARY KEY CHECK(id=1), secret BLOB NOT NULL,
    published BLOB, disabled INTEGER NOT NULL DEFAULT 0
);
INSERT OR REPLACE INTO short_profile(id,secret) VALUES (1,randomblob(32));
CREATE TABLE IF NOT EXISTS short_dirty (id INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS short_spill (
    id INTEGER PRIMARY KEY CHECK(id=1), revision BLOB, entries INTEGER NOT NULL
);
INSERT OR REPLACE INTO short_spill VALUES(1,NULL,0);
CREATE TABLE IF NOT EXISTS short_sizes(id INTEGER PRIMARY KEY, entries INTEGER NOT NULL);
DELETE FROM short_sizes;
DROP TABLE IF EXISTS short_disk;
DROP TRIGGER IF EXISTS short_terms_ai;
DROP TRIGGER IF EXISTS short_terms_ad;
DROP TRIGGER IF EXISTS short_terms_au;
CREATE TRIGGER short_terms_ai AFTER INSERT ON clips BEGIN
    UPDATE short_terms SET token=randomblob(32);
    INSERT INTO short_dirty VALUES(new.id) ON CONFLICT DO NOTHING;
END;
CREATE TRIGGER short_terms_ad AFTER DELETE ON clips BEGIN
    UPDATE short_terms SET token=randomblob(32);
    UPDATE short_profile SET disabled=0 WHERE disabled=1;
    INSERT INTO short_dirty VALUES(old.id) ON CONFLICT DO NOTHING;
END;
CREATE TRIGGER short_terms_au AFTER UPDATE OF
    id,rowid,_rowid_,oid,preview_text,index_text,ocr_text,file_paths,note,quick_paste_key,source_app
    ON clips
BEGIN
    UPDATE short_terms SET token=randomblob(32);
    UPDATE short_profile SET disabled=0 WHERE disabled=1;
    INSERT INTO short_dirty VALUES(old.id),(new.id) ON CONFLICT DO NOTHING;
END;
