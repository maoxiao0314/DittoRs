#!/usr/bin/env bash
# Run in the release checkout after both manifests have been verified.
set -euo pipefail

tag=$GITHUB_REF_NAME
[[ $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]
repo=$GITHUB_REPOSITORY
branch="chore/sync-distribution-$tag"
files=(Casks/dittors.rb bucket/dittors.json)
main=$(git rev-parse origin/main)

manual() {
    echo "::warning::Release $tag is published. $1" | tee -a "$GITHUB_STEP_SUMMARY"
    exit 0
}

if git diff --quiet "$main" -- "${files[@]}"; then
    echo "Both manifests are already current on main."
    exit 0
fi
current=$(git show "$main:bucket/dittors.json" | jq -er .version)
if printf '%s\n' "${tag#v}" "$current" | sort -VuC; then
    echo "Skipping $tag because main already tracks a newer release (v$current)."
    exit 0
fi

base=$main
if git show-ref --verify --quiet "refs/remotes/origin/$branch"; then
    base=$(git rev-parse "origin/$branch")
    if ! git diff --quiet "$main...$base" -- . ':(exclude)bucket/dittors.json' ':(exclude)Casks/dittors.rb'; then
        echo "::error::$branch contains changes outside the two manifests."
        exit 1
    fi
    git merge-base --is-ancestor "$main" "$base" || manual "Review the stale $branch branch."
fi

# Never check out or run an existing branch. Build the exact allowed tree from main.
git merge-base --is-ancestor HEAD "$main" || manual "The release commit is not on main."
git diff --quiet HEAD "$main" -- "${files[@]}" || manual "Review intervening manifest edits on main."
export GIT_INDEX_FILE="$RUNNER_TEMP/distribution.index"
git read-tree "$main"
git add -- "${files[@]}"
tree=$(git write-tree)
[[ $(git diff --name-only --no-renames "$main" "$tree") == "$(printf '%s\n' "${files[@]}")" &&
   $(git ls-tree "$tree" -- "${files[@]}" | cut -d' ' -f1) == $'100644\n100644' ]] ||
    manual "Expected two regular, non-executable manifest changes."
if [[ $(jq -er .version bucket/dittors.json) != "${tag#v}" ]] ||
    ! grep -Fxq "  version \"${tag#v}\"" Casks/dittors.rb; then
    manual "Both manifests must declare the release version."
fi

require_latest() {
    local latest
    latest=$(gh api "repos/$repo/releases/latest" --jq .tag_name)
    [[ $latest == "$tag" ]] || manual "$tag is no longer the latest release."
}
require_latest

title="Sync Scoop and Homebrew for $tag"
issue=$(gh issue list --repo "$repo" --state open --limit 100 --json title,url,author |
    jq -r --arg title "$title" '.[] | select(.title == $title and .author.login == "app/github-actions") | .url')
if [[ -z $issue ]]; then
    issue=$(gh issue create --repo "$repo" --title "$title" \
        --body "Track the verified ZIP and DMG manifest updates for [$tag]($GITHUB_SERVER_URL/$repo/releases/tag/$tag).") ||
        manual "Could not create the tracking issue. Check Actions issue permissions and rerun."
fi
[[ $issue == "$GITHUB_SERVER_URL/$repo/issues/"* && ${issue##*/} =~ ^[0-9]+$ && $issue != *$'\n'* ]] ||
    manual "Could not identify a unique tracking issue."
echo "Tracking issue: $issue"

subject="chore(distribution): sync Scoop and Homebrew for $tag"
body="Update both architectures from verified ZIP and DMG checksums for $tag. Closes #${issue##*/}."
head=$base
if [[ $(git rev-parse "$base^{tree}") != "$tree" ]]; then
    head=$(git -c user.name='github-actions[bot]' \
        -c user.email='41898282+github-actions[bot]@users.noreply.github.com' \
        commit-tree "$tree" -p "$base" -m "$subject")
    git -c credential.helper='!gh auth git-credential' push origin "$head:refs/heads/$branch"
fi

pr=$(gh pr list --repo "$repo" --base main --head "$branch" --state open \
    --json isCrossRepository,url --jq '.[] | select(.isCrossRepository == false) | .url')
if [[ -z $pr ]]; then
    if ! pr=$(gh pr create --repo "$repo" --base main --head "$branch" \
        --title "$subject" --body "$body" 2>"$RUNNER_TEMP/create-pr.log"); then
        cat "$RUNNER_TEMP/create-pr.log" >&2
        if grep -Eq 'GitHub Actions is not permitted to create or approve pull requests|Resource not accessible by integration \(createPullRequest\)' "$RUNNER_TEMP/create-pr.log"; then
            manual "Enable Actions PR creation in Settings > Actions > General or open $GITHUB_SERVER_URL/$repo/compare/main...$branch?expand=1"
        fi
        exit 1
    fi
fi
echo "Distribution PR: $pr" | tee -a "$GITHUB_STEP_SUMMARY"

# A GITHUB_TOKEN push need not trigger CI. Check both Git refs and the bot PR here.
metadata=$(gh pr view "$pr" --repo "$repo" \
    --json state,isDraft,isCrossRepository,author,baseRefName,baseRefOid,headRefName,headRefOid)
jq -e --arg main "$main" --arg branch "$branch" --arg head "$head" '
    .state == "OPEN" and .isDraft == false and .isCrossRepository == false and
    .author.login == "app/github-actions" and .author.is_bot == true and
    .baseRefName == "main" and .baseRefOid == $main and .headRefName == $branch and .headRefOid == $head
' <<<"$metadata" >/dev/null || manual "Unexpected PR author or refs. Review $pr."
require_latest
gh pr merge "$pr" --repo "$repo" --squash --match-head-commit "$head" --subject "$subject" --body "$body" ||
    manual "GitHub declined the merge. Review permissions, required checks and current head at $pr."
merged=$(gh pr view "$pr" --repo "$repo" --json mergeCommit,state --jq 'select(.state == "MERGED") | .mergeCommit.oid // empty')
[[ -n $merged ]] || manual "Merge not yet complete. Follow $pr."
actual=$(gh api "repos/$repo/git/commits/$merged" --jq .tree.sha)
[[ $actual == "$tree" ]] || manual "The merged tree changed. Inspect $pr and main."
echo "Verified the merged tree at $merged via $pr." | tee -a "$GITHUB_STEP_SUMMARY"
bash "$(dirname "$0")/delete-merged-branch.sh" "$branch" "$head" ||
    manual "The manifests are merged. Could not remove the verified head of $branch."
