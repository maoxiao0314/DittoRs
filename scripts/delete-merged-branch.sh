#!/usr/bin/env bash
# Both callers supply the head they verified at merge time. Never follow a moved ref.
set -euo pipefail

branch=$1
sha=$2
[[ $branch =~ ^chore/sync-distribution-v[0-9]+\.[0-9]+\.[0-9]+$ || $branch == dependabot/* ]]
[[ $sha =~ ^[0-9a-f]{40}$ ]]

# shellcheck disable=SC2016 # GraphQL variables are bound separately.
repo_id=$(gh api graphql -f query='query($owner: String!, $name: String!, $branch: String!, $ref: String!) {
  repository(owner: $owner, name: $name) {
    id
    ref(qualifiedName: $ref) { target { oid } branchProtectionRule { id } }
    head: pullRequests(states: OPEN, headRefName: $branch, first: 1) { totalCount }
    base: pullRequests(states: OPEN, baseRefName: $branch, first: 1) { totalCount }
  }
}' -f owner="${GITHUB_REPOSITORY%/*}" -f name="${GITHUB_REPOSITORY#*/}" \
    -f branch="$branch" -f ref="refs/heads/$branch" |
    jq -er --arg sha "$sha" '.data.repository | if .ref.target.oid == $sha and
        .ref.branchProtectionRule == null and .head.totalCount == 0 and .base.totalCount == 0
        then .id else "skip" end')
if [[ $repo_id == skip ]]; then
    echo "Skipping absent, changed, protected or referenced branch $branch."
    exit 0
fi

# shellcheck disable=SC2016 # beforeOid makes deletion conditional in the same operation.
gh api graphql -f query='mutation($repo: ID!, $ref: GitRefname!, $sha: GitObjectID!) {
  updateRefs(input: {repositoryId: $repo, refUpdates: [{
    name: $ref, beforeOid: $sha, afterOid: "0000000000000000000000000000000000000000"
  }]}) { clientMutationId }
}' -f repo="$repo_id" -f ref="refs/heads/$branch" -f sha="$sha" --silent
echo "Removed $branch at $sha."
