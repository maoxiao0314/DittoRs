#!/usr/bin/env bash
# Compare both the push and the release. A docs-only follow-up must not hide
# earlier source changes, and reverting a build input still needs a full run.
set -euo pipefail

[[ $# == 2 ]]
package_workflow() {
    # Treat an immutable pin and its matching major tag as the same action.
    git show "$1:$2" | sed -E 's|^([[:space:]]*- uses: actions/[^@ ]+@)[0-9a-f]{40} # (v[0-9]+)\.[0-9]+\.[0-9]+$|\1\2|'
}

for base in "$@"; do
    git merge-base --is-ancestor "$base" HEAD 2>/dev/null
    # The app embeds its offline release notes at build time.
    git diff --quiet "$base" HEAD -- CHANGELOG.md
    git diff --quiet "$base" HEAD -- . \
        ':(exclude,top,glob)*.md' ':(exclude)docs/*.md' \
        ':(exclude)bucket/dittors.json' ':(exclude)Casks/dittors.rb' \
        ':(exclude).github/dependabot.yml' ':(exclude).github/workflows/ci.yml' \
        ':(exclude).github/workflows/release.yml' \
        ':(exclude).github/workflows/linux-package.yml' ':(exclude).github/workflows/macos-package.yml' \
        ':(exclude).github/workflows/cleanup-branches.yml' ':(exclude)scripts/delete-merged-branch.sh' \
        ':(exclude)scripts/ci-metadata.sh' ':(exclude)scripts/sync-distribution.sh' \
        ':(exclude)scripts/release_notes.py' ':(exclude)scripts/test_release.py'
    for file in .github/workflows/{linux,macos}-package.yml; do
        git diff --quiet "$base" HEAD -- "$file" && continue
        before=$(package_workflow "$base" "$file")
        after=$(package_workflow HEAD "$file")
        [[ $before == "$after" ]]
    done
done
