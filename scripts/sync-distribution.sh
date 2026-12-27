#!/usr/bin/env bash
# Run in the release checkout after both manifests have been verified.
set -euo pipefail

tag=$GITHUB_REF_NAME
[[ $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]
branch="chore/sync-distribution-$tag"
files=(bucket/dittors.json Casks/dittors.rb)
if git diff --quiet origin/main -- "${files[@]}"; then
    echo "Both manifests are already current on main."
    exit 0
fi
current=$(git show origin/main:bucket/dittors.json | python3 -c 'import json, sys; print(json.load(sys.stdin)["version"])')
if printf '%s\n' "${tag#v}" "$current" | sort -VuC; then
    echo "Skipping $tag because main already tracks a newer release (v$current)."
    exit 0
fi

base=origin/main
if git show-ref --verify --quiet "refs/remotes/origin/$branch"; then
    base="origin/$branch"
    if ! git diff --quiet "origin/main...$base" -- . ':(exclude)bucket/dittors.json' ':(exclude)Casks/dittors.rb'; then
        echo "::error::$branch contains changes outside the two manifests."
        exit 1
    fi
fi

if ! git diff --quiet "$base" -- "${files[@]}"; then
    # Use the remote tree as parent without checking out or executing branch code.
    export GIT_INDEX_FILE="$RUNNER_TEMP/distribution.index"
    git read-tree "$base"
    git add -- "${files[@]}"
    commit=$(git -c user.name='github-actions[bot]' \
        -c user.email='41898282+github-actions[bot]@users.noreply.github.com' \
        commit-tree "$(git write-tree)" -p "$base" -m "chore(distribution): sync Scoop and Homebrew for $tag")
    git -c credential.helper='!gh auth git-credential' push origin "$commit:refs/heads/$branch"
fi

pr=$(gh pr list --repo "$GITHUB_REPOSITORY" --base main --head "$branch" --state open \
    --json isCrossRepository,url --jq '.[] | select(.isCrossRepository == false) | .url')
if [[ -n $pr ]]; then
    echo "Updated existing pull request $pr"
elif pr=$(gh pr create --repo "$GITHUB_REPOSITORY" --base main --head "$branch" \
    --title "chore(distribution): sync Scoop and Homebrew for $tag" \
    --body "Update both architectures from the verified ZIP and DMG checksums for [$tag]($GITHUB_SERVER_URL/$GITHUB_REPOSITORY/releases/tag/$tag)." 2>&1); then
    echo "$pr"
elif [[ $pr == *"GitHub Actions is not permitted to create or approve pull requests"* ||
        $pr == *"Resource not accessible by integration (createPullRequest)"* ]]; then
    echo "::warning::Release $tag is published. Enable 'Allow GitHub Actions to create and approve pull requests' in Settings > Actions > General > Workflow permissions, then rerun this job."
    echo "Open the distribution PR manually: $GITHUB_SERVER_URL/$GITHUB_REPOSITORY/compare/main...$branch?expand=1" | tee -a "$GITHUB_STEP_SUMMARY"
else
    echo "$pr" >&2
    exit 1
fi
