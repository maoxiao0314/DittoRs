"""Exercise release automation without publishing a tag or contacting GitHub."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import release_notes

SCRIPTS = Path(__file__).resolve().parent


class ReleaseNotesTest(unittest.TestCase):
    def test_exact_tag_keeps_subheadings_and_fenced_examples(self):
        log = """## v1.2.30 · Different release
other
## v1.2.3 · 标题

### Fixes
修复
```
## Example
```

## v1.2.2
older"""
        self.assertEqual(release_notes.extract(log, "v1.2.3"), "### Fixes\n修复\n```\n## Example\n```")
        self.assertEqual(release_notes.extract(log, "v1.2.2"), "older")

    def test_fallback_for_missing_or_empty_section(self):
        for log in ("## v1.2.30\nother", "## v1.2.3\r\n\r\n## v1.2.2\r\nolder"):
            notes = release_notes.extract(log, "v1.2.3")
            self.assertIn("DittoRs v1.2.3", notes)
            self.assertIn("SHA256SUMS.txt", notes)
            self.assertNotIn("older", notes)


@unittest.skipUnless(os.name == "posix", "distribution automation runs on Ubuntu")
class DistributionTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.repo = self.root / "checkout"
        self.repo.mkdir()
        self.env = dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
                        GIT_ALLOW_PROTOCOL="file", GITHUB_REF_NAME="v1.2.3", RUNNER_TEMP=tmp.name,
                        GITHUB_REPOSITORY="example/project", GITHUB_SERVER_URL="https://github.com",
                        GITHUB_STEP_SUMMARY=str(self.root / "summary"), PATH=tmp.name + ":" + os.environ["PATH"])
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.invalid")
        self.write("bucket/dittors.json", '{"version":"1.2.2"}')
        self.write("Casks/dittors.rb", "old")
        self.write(".github/workflows/linux-package.yml", "      - uses: actions/checkout@v7\n")
        self.base = self.commit()

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.repo, env=self.env, text=True).strip()

    def write(self, name, text):
        path = self.repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def commit(self):
        self.git("add", ".")
        self.git("commit", "-qm", "fixture")
        return self.git("rev-parse", "HEAD")

    def script(self, name, *args, **env):
        return subprocess.run(["bash", SCRIPTS / name, *args], cwd=self.repo, env=self.env | env,
                              capture_output=True, text=True)

    def test_reuse_checks_both_the_push_and_release_inputs(self):
        def reusable(before):
            return self.script("ci-metadata.sh", before, self.base).returncode == 0

        self.write(".github/workflows/linux-package.yml", "      - uses: actions/checkout@" + "a" * 40 + " # v7.0.1\n")
        self.write(".github/dependabot.yml", "version: 2")
        self.write("scripts/release_notes.py", "notes")
        metadata = self.commit()
        self.assertTrue(reusable(self.base))
        self.assertFalse(reusable("missing-ref"))
        self.write(".github/workflows/linux-package.yml", "      - uses: actions/setup-python@v7\n")
        self.commit()
        self.assertFalse(reusable(metadata))
        self.write(".github/workflows/linux-package.yml", "      - run: build\n")
        build = self.commit()
        self.assertFalse(reusable(metadata))
        self.write("README.md", "documentation")
        self.commit()
        self.assertFalse(reusable(build))
        self.git("restore", "--source", metadata, ".github/workflows/linux-package.yml")
        self.commit()
        self.assertFalse(reusable(build))
        self.write("Cargo.lock", "changed")
        self.commit()
        self.assertFalse(reusable(metadata))

    def prepare_origin(self):
        self.git("init", "-q", "--bare", str(self.root / "origin"))
        self.git("remote", "add", "origin", str(self.root / "origin"))
        self.write("README.md", "change after release")
        main = self.commit()
        self.git("push", "-q", "origin", "main")
        self.git("switch", "-q", "--detach", self.base)
        gh = self.root / "gh"
        gh.write_text("""#!/bin/sh
case "$1 $2" in
    "pr list") echo "$OPEN_PR" ;;
    "pr create") echo create >> "$RUNNER_TEMP/calls"
                 if [ -n "$FAIL" ]; then echo "$FAIL" >&2; exit 1; fi
                 echo https://github.com/example/project/pull/1 ;;
    *) exit 2 ;;
esac
""")
        gh.chmod(0o755)
        return main

    def test_sync_skips_current_manifests_and_rejects_unrelated_branch_changes(self):
        self.prepare_origin()
        sync = "sync-distribution.sh"
        self.script(sync).check_returncode()
        self.assertFalse((self.root / "calls").exists())
        self.write("unrelated", "keep this change")
        existing = self.commit()
        branch = "chore/sync-distribution-v1.2.3"
        self.git("push", "-q", "origin", "HEAD:refs/heads/" + branch)
        self.git("switch", "-q", "--detach", self.base)
        self.write("bucket/dittors.json", "new")
        result = self.script(sync)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("outside the two manifests", result.stdout)
        self.assertEqual(self.git("rev-parse", "origin/" + branch), existing)
        self.assertFalse((self.root / "calls").exists())

    def test_rerun_cannot_downgrade_a_newer_release(self):
        self.prepare_origin()
        self.write("bucket/dittors.json", '{"version":"1.1.10"}')
        result = self.script("sync-distribution.sh", GITHUB_REF_NAME="v1.1.10")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("newer", result.stdout)
        self.assertFalse((self.root / "calls").exists())

    def test_sync_retries_without_overwriting_main_or_duplicating_prs(self):
        main = self.prepare_origin()
        self.write("bucket/dittors.json", '{"version":"1.2.3"}')
        self.write("Casks/dittors.rb", "new")
        branch = "origin/chore/sync-distribution-v1.2.3"
        sync = "sync-distribution.sh"
        denied = self.script(sync, FAIL="GitHub Actions is not permitted to create or approve pull requests")
        self.assertEqual(denied.returncode, 0, denied.stderr)
        self.assertIn("::warning::", denied.stdout)
        head = self.git("rev-parse", branch)
        self.assertEqual(self.git("rev-parse", head + "^"), main)
        self.assertEqual(self.git("diff", "--name-only", main, head), "Casks/dittors.rb\nbucket/dittors.json")
        self.assertNotEqual(self.script(sync, FAIL="network failure").returncode, 0)
        self.script(sync).check_returncode()
        self.assertEqual(self.git("rev-parse", branch), head)
        self.write("Casks/dittors.rb", "updated")
        self.script(sync, OPEN_PR="https://github.com/example/project/pull/1").check_returncode()
        self.assertEqual(self.git("rev-parse", branch + "^"), head)
        self.assertEqual(self.git("show", branch + ":Casks/dittors.rb"), "updated")
        self.assertEqual((self.root / "calls").read_text().count("create"), 3)
        self.assertEqual(self.git("rev-parse", "origin/main"), main)
