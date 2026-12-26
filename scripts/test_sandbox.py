"""Run the benchmark corpus checks against disposable files only."""

import json
import runpy
import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path
from unittest.mock import patch

from sandbox import Corpus


class SandboxCorpusTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()

    def test_extended_ditto_corpus_keeps_all_images_distinct(self):
        pictures = {image for _, image in Corpus.samples(100_000) if image}
        self.assertEqual(len(pictures), 10_000)
        self.assertTrue(all(p.startswith(b"\x89PNG\r\n\x1a\n") for p in pictures))

    def test_ditto_comparison_scales_both_tables(self):
        make = runpy.run_path(str(Path(__file__).with_name("compare-storage.py")))["make_ditto"]
        source = self.root / "sample.db"
        make(source, 20)
        with closing(sqlite3.connect(source)) as db:
            counts = db.execute("""
                SELECT count(*), sum(strClipBoardFormat = 'PNG')
                FROM Main JOIN Data ON Main.lID = Data.lParentID
            """).fetchone()
        self.assertEqual(counts, (20, 2))

    def test_restore_comparison_rejects_swapped_payloads_even_when_counts_match(self):
        check = runpy.run_path(str(Path(__file__).with_name("compare-storage.py")))["check_restored"]
        source = self.root / "Ditto.db"
        with closing(sqlite3.connect(source)) as db:
            db.executescript("""
                CREATE TABLE Data(lParentID, strClipBoardFormat, ooData);
                INSERT INTO Data VALUES(7,'PNG',X'41'),(9,'PNG',X'42');
            """)
        with closing(sqlite3.connect(self.root / "history.db")) as db:
            db.executescript("""
                CREATE TABLE import_map(clip_id,original_id);
                INSERT INTO import_map VALUES(1,9),(2,7);
            """)
        manifest = self.root / "sample.jsonl"
        assets = self.root / "sample.jsonl.assets"
        assets.mkdir()
        rows = []
        for n, body in enumerate((b"B", b"A"), 1):
            (assets / str(n)).write_bytes(body)
            rows.append(json.dumps({"id": n, "formats": [{"name": "PNG", "asset": str(n)}]}))
        manifest.write_text("\n".join(rows), encoding="utf-8")
        check(source, self.root, manifest)
        (assets / "1").write_bytes(b"A")
        (assets / "2").write_bytes(b"B")
        with self.assertRaisesRegex(ValueError, "payload mismatch"):
            check(source, self.root, manifest)

    def test_copyq_tab_is_repeatable_and_refuses_overwrite(self):
        path = self.root / "sample.cpq"
        Corpus.copyq(path)
        data = path.read_bytes()
        self.assertTrue(data.startswith(b"\0\0\0\x08CopyQ v4"))
        self.assertEqual(data.count(b"\x89PNG\r\n\x1a\n"), 1000)
        self.assertEqual(data.count("Clipboard 剪贴板 sample ".encode()), 9000)
        self.assertEqual(data.count(Corpus.text(9999).encode()), 1)
        self.assertEqual(len({image for _, image in Corpus.samples() if image}), 1000)
        with self.assertRaises(FileExistsError):
            Corpus.copyq(path)

    def test_offline_scan_validates_count_images_and_exact_result(self):
        path = self.root / "history.db"
        with closing(sqlite3.connect(path)) as db, db:
            db.execute("CREATE TABLE clips(preview_text, primary_kind)")
            db.executemany(
                "INSERT INTO clips VALUES (?, ?)",
                (
                    ("" if image else Corpus.text(i), "image" if image else "text")
                    for i, image in Corpus.samples()
                ),
            )
        result = Corpus.query("dittors", path)
        self.assertEqual(len(result["samples_ms"]), 9)
        if "page_bytes" in result:
            self.assertGreater(result["page_bytes"]["clips"], 0)
            self.assertEqual(sum(result["page_bytes"].values()), path.stat().st_size)
        with closing(sqlite3.connect(path)) as db, db:
            db.execute("UPDATE clips SET preview_text='wrong 09999' WHERE rowid=1")
        with self.assertRaisesRegex(ValueError, "one matching"):
            Corpus.query("dittors", path)
        with closing(sqlite3.connect(path)) as db, db:
            db.execute("DELETE FROM clips WHERE rowid=1")
        with self.assertRaisesRegex(ValueError, "counts"):
            Corpus.query("dittors", path)

    def test_seed_requires_existing_empty_database_and_known_schema(self):
        path = self.root / "history.db"
        with self.assertRaises(sqlite3.OperationalError):
            Corpus.seed("clipboardx", path)
        self.assertFalse(path.exists())
        with closing(sqlite3.connect(path)) as db, db:
            db.executescript("""
                CREATE TABLE schema_meta(key, value);
                INSERT INTO schema_meta VALUES ('version', '99');
                CREATE TABLE clip_items(id);
            """)
        with self.assertRaisesRegex(ValueError, "schema v4"):
            Corpus.seed("clipboardx", path)
        with closing(sqlite3.connect(path)) as db, db:
            db.execute("INSERT INTO clip_items VALUES(1)")
        with self.assertRaisesRegex(ValueError, "Nonempty"):
            Corpus.seed("clipboardx", path)

    def test_cli_rejects_host_environment(self):
        with (
            patch("sys.argv", ["Corpus.py", "CopyQ", str(self.root / "sample.cpq"), "--mode", "seed"]),
            patch("os.getlogin", return_value="HostUser"),
            patch("sys.stderr"),
        ):
            with self.assertRaises(SystemExit):
                Corpus.main()
        self.assertFalse((self.root / "sample.cpq").exists())
