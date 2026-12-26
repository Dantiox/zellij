#!/usr/bin/env bash
# Run in a disposable, clean GitHub Actions checkout only.
set -euo pipefail
exec </dev/null
base=58296b53e0e51bf2c33e353fbc31f6f272f27336
tag="${1:?expected a stable upstream tag}"
[[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]
[[ -z "$(git status --porcelain)" ]]
fork=$(git rev-parse HEAD)
remote=https://github.com/zellij-org/zellij.git
timeout 240 git fetch --no-tags --depth=1 "$remote" "$base" "refs/tags/$tag:refs/downstream/candidate"
target=$(git rev-parse 'refs/downstream/candidate^{commit}')
git switch --detach "$target"
# Preserve upstream metadata. Only the downstream source delta belongs in the candidate.
git diff --binary --full-index "$base" "$fork" -- . ':!.github' ':!README.md' ':!FORK.md' ':!SECURITY-ROADMAP.md' |
    git apply --3way --index
git diff --cached --check
echo "Upstream $tag ($target) with downstream changes from $fork" >> "$GITHUB_STEP_SUMMARY"
