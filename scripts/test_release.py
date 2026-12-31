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
        self.write("scripts/delete-merged-branch.sh", "cleanup")
        self.write(".github/workflows/cleanup-branches.yml", "merged only")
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

    def test_installed_release_notes_are_a_binary_input(self):
        self.write("CHANGELOG.md", "## v1.2.3 · Embedded notes")
        self.commit()
        self.assertNotEqual(self.script("ci-metadata.sh", self.base, self.base).returncode, 0)

    def prepare_origin(self):
        self.git("init", "-q", "--bare", str(self.root / "origin"))
        self.git("remote", "add", "origin", str(self.root / "origin"))
        self.write("README.md", "change after release")
        main = self.commit()
        self.git("push", "-q", "origin", "main")
        self.git("switch", "-q", "--detach", self.base)
        gh = self.root / "gh"
        gh.write_text(r"""#!/bin/sh
set -e
calls=$RUNNER_TEMP/calls
case "$1 $2" in
    "api repos/example/project/releases/latest")
        if [ -e "$RUNNER_TEMP/created" ]; then echo "${FINAL_TAG:-v1.2.3}"; else echo "${LATEST_TAG:-v1.2.3}"; fi ;;
    "api repos/example/project/git/commits/merged")
        if [ -n "$DIFFERENT_TREE" ]; then echo changed; else git rev-parse 'origin/chore/sync-distribution-v1.2.3^{tree}'; fi ;;
    "api graphql")
        case "$*" in
            *"query=mutation("*)
                printf '%s\n' "$*" >> "$RUNNER_TEMP/deleted"
                [ -z "$CHANGED_DURING_DELETE" ] || exit 1 ;;
            *"query=query("*)
                oid=${OID:-$(git rev-parse origin/chore/sync-distribution-v1.2.3)}
                jq -n --arg oid "$oid" --argjson base "${BASE_COUNT:-0}" --argjson head "${HEAD_COUNT:-0}" \
                    --arg protected "$PROTECTED" '
                    {data:{repository:{id:"test",ref:{target:{oid:$oid},
                    branchProtectionRule:(if $protected == "" then null else {id:"rule"} end)},
                    head:{totalCount:$head},base:{totalCount:$base}}}}' ;;
            *) exit 2 ;;
        esac ;;
    "issue list")
        if [ -e "$RUNNER_TEMP/issue" ]; then cat "$RUNNER_TEMP/issue"; else echo '[]'; fi ;;
    "issue create")
        echo issue >> "$calls"
        [ -z "$ISSUE_DENIED" ] || exit 1
        echo '[{"title":"Sync Scoop and Homebrew for v1.2.3","author":{"login":"app/github-actions"},"url":"https://github.com/example/project/issues/8"}]' > "$RUNNER_TEMP/issue"
        echo https://github.com/example/project/issues/8 ;;
    "pr list") echo "$OPEN_PR" ;;
    "pr create") echo create >> "$calls"
                 [ -f "$RUNNER_TEMP/issue" ]
                 case "$*" in *"Closes #8."*) ;; *) exit 2 ;; esac
                 if [ -n "$FAIL" ]; then echo "$FAIL" >&2; exit 1; fi
                 touch "$RUNNER_TEMP/created"
                 echo https://github.com/example/project/pull/1 ;;
    "pr view")
        case "$*" in *"--json mergeCommit"*) echo merged; exit 0 ;; esac
        if [ -z "$OVERRIDE" ]; then OVERRIDE='{}'; fi
        jq -n --arg main "$(git rev-parse origin/main)" --arg head "$(git rev-parse origin/chore/sync-distribution-v1.2.3)" \
            --argjson override "$OVERRIDE" '
            {state:"OPEN",isDraft:false,isCrossRepository:false,author:{login:"app/github-actions",is_bot:true},
             baseRefName:"main",baseRefOid:$main,headRefName:"chore/sync-distribution-v1.2.3",headRefOid:$head} + $override' ;;
    "pr merge")
        echo "$*" >> "$calls"
        [ -z "$MERGE_DENIED" ] || exit 1 ;;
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
        self.write("bucket/dittors.json", '{"version":"1.2.3"}')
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
        self.write("Casks/dittors.rb", '  version "1.2.3"\n')
        branch = "origin/chore/sync-distribution-v1.2.3"
        sync = "sync-distribution.sh"
        denied = self.script(sync, FAIL="GitHub Actions is not permitted to create or approve pull requests")
        self.assertEqual(denied.returncode, 0, denied.stderr)
        self.assertIn("::warning::", denied.stdout)
        head = self.git("rev-parse", branch)
        self.assertEqual(self.git("rev-parse", head + "^"), main)
        self.assertEqual(self.git("diff", "--name-only", main, head), "Casks/dittors.rb\nbucket/dittors.json")
        self.assertNotEqual(self.script(sync, FAIL="network failure").returncode, 0)
        self.assertIn("Verified the merged tree", self.script(sync).stdout)
        self.assertEqual(self.git("rev-parse", branch), head)
        self.write("Casks/dittors.rb", '  version "1.2.3"\n# updated')
        self.script(sync, OPEN_PR="https://github.com/example/project/pull/1").check_returncode()
        self.assertEqual(self.git("rev-parse", branch + "^"), head)
        self.assertEqual(self.git("show", branch + ":Casks/dittors.rb"), 'version "1.2.3"\n# updated')
        calls = (self.root / "calls").read_text().splitlines()
        self.assertEqual(calls[:4], ["issue", "create", "create", "create"])
        self.assertEqual(len(calls), 6)
        for call, expected in zip(calls[4:], [head, self.git("rev-parse", branch)]):
            self.assertIn("pr merge https://github.com/example/project/pull/1", call)
            self.assertIn("--squash --match-head-commit " + expected, call)
            self.assertNotIn("--admin", call)
        self.assertEqual(self.git("rev-parse", "origin/main"), main)

    def prepare_manifests(self):
        self.prepare_origin()
        self.write("bucket/dittors.json", '{"version":"1.2.3"}')
        self.write("Casks/dittors.rb", '  version "1.2.3"\n')

    def test_auto_merge_rejects_other_prs_and_changed_refs(self):
        self.prepare_manifests()
        for override in (
            '{"author":{"login":"app/dependabot","is_bot":true}}',
            '{"author":{"login":"someone","is_bot":false}}',
            '{"isCrossRepository":true}', '{"isDraft":true}', '{"state":"CLOSED"}',
            '{"headRefOid":"changed"}', '{"baseRefOid":"changed"}',
            '{"headRefName":"other"}', '{"baseRefName":"stable"}',
        ):
            with self.subTest(override=override):
                result = self.script("sync-distribution.sh", OVERRIDE=override,
                                     OPEN_PR="https://github.com/example/project/pull/1")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("Unexpected PR", result.stdout)
        self.assertEqual((self.root / "calls").read_text(), "issue\n")

    def test_auto_merge_rechecks_latest_release_and_obeys_protection(self):
        self.prepare_manifests()
        sync = "sync-distribution.sh"
        self.assertIn("no longer the latest", self.script(sync, LATEST_TAG="v1.3.0").stdout)
        self.assertFalse((self.root / "calls").exists())
        self.assertIn("no longer the latest", self.script(sync, FINAL_TAG="v1.3.0").stdout)
        self.assertEqual((self.root / "calls").read_text(), "issue\ncreate\n")
        denied = self.script(sync, MERGE_DENIED="yes", OPEN_PR="https://github.com/example/project/pull/1")
        self.assertEqual(denied.returncode, 0, denied.stderr)
        self.assertIn("GitHub declined the merge", denied.stdout)
        self.assertEqual((self.root / "calls").read_text().count("pr merge"), 1)

    def test_auto_merge_checks_versions_and_reports_changed_merge_tree(self):
        self.prepare_manifests()
        sync = "sync-distribution.sh"
        self.write("Casks/dittors.rb", '  version "1.2.2"\n')
        self.assertIn("release version", self.script(sync).stdout)
        self.assertFalse((self.root / "calls").exists())
        self.write("Casks/dittors.rb", '  version "1.2.3"\n')
        result = self.script(sync, DIFFERENT_TREE="yes")
        self.assertIn("The merged tree changed", result.stdout)
        self.assertNotIn("Verified the merged tree", result.stdout)
        self.assertFalse((self.root / "deleted").exists())

    def test_sync_deletes_only_the_verified_head_after_merge(self):
        self.prepare_manifests()
        self.script("sync-distribution.sh").check_returncode()
        branch = "chore/sync-distribution-v1.2.3"
        sha = self.git("rev-parse", "origin/" + branch)
        request = (self.root / "deleted").read_text()
        self.assertIn("ref=refs/heads/" + branch, request)
        self.assertIn("sha=" + sha, request)
        self.assertIn("beforeOid: $sha", request)
        self.assertNotIn("force:", request)

    def test_cleanup_leaves_changed_referenced_and_protected_branches_alone(self):
        self.prepare_origin()
        cleanup = "delete-merged-branch.sh"
        sha = "b" * 40
        self.assertNotEqual(self.script(cleanup, "main", sha, OID=sha).returncode, 0)
        for override in (dict(OID="c"*40), dict(HEAD_COUNT="1"), dict(BASE_COUNT="1"), dict(PROTECTED="yes")):
            self.script(cleanup, "dependabot/cargo/test", sha, **({"OID": sha} | override)).check_returncode()
        self.assertFalse((self.root / "deleted").exists())
        self.script(cleanup, "dependabot/cargo/test", sha, OID=sha).check_returncode()
        self.assertIn("ref=refs/heads/dependabot/cargo/test", (self.root / "deleted").read_text())

    def test_branch_change_during_cleanup_never_forces_a_retry(self):
        self.prepare_manifests()
        result = self.script("sync-distribution.sh", CHANGED_DURING_DELETE="yes")
        result.check_returncode()
        self.assertIn("Could not remove the verified head", result.stdout)
        self.assertEqual((self.root / "deleted").read_text().count("query=mutation("), 1)

    def test_no_pr_without_both_regular_manifests_and_issue(self):
        self.prepare_manifests()
        sync = "sync-distribution.sh"
        self.git("restore", "Casks/dittors.rb")
        self.assertIn("two regular", self.script(sync).stdout)
        self.write("Casks/dittors.rb", '  version "1.2.3"\n')
        cask = self.repo / "Casks/dittors.rb"
        cask.chmod(0o755)
        self.assertIn("two regular", self.script(sync).stdout)
        self.assertFalse((self.root / "calls").exists())
        cask.chmod(0o644)
        self.assertIn("tracking issue", self.script(sync, ISSUE_DENIED="yes").stdout)
        self.assertEqual((self.root / "calls").read_text(), "issue\n")
        self.assertFalse(self.git("branch", "-r", "--list", "origin/chore/*"))
