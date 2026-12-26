#!/usr/bin/env bash
# Run only in a clean, disposable checkout. A candidate switches the source tree.
set -euo pipefail
exec </dev/null
base=58296b53e0e51bf2c33e353fbc31f6f272f27336
requested=${1:?expected personal or a stable upstream tag}
tag=$requested
if [[ "$tag" == personal ]]; then tag=v0.46.2; fi
[[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]
[[ -z "$(git status --porcelain)" ]]
fork=$(git rev-parse HEAD)
[[ "$fork" == "${GITHUB_SHA:-$fork}" ]]
remote=https://github.com/zellij-org/zellij.git
ref="refs/tags/$tag"
# Compare the advertised peeled commit with a separate shallow fetch.
advertised=$(timeout 60 git ls-remote --exit-code "$remote" "$ref" "$ref^{}" |
    awk -v ref="$ref" '$2==ref {tag=$1} $2==ref"^{}" {commit=$1} END{print commit ? commit : tag}')
[[ "$advertised" =~ ^[0-9a-f]{40}$ ]]
timeout 240 git fetch --no-tags --depth=1 "$remote" "$base" "$ref:refs/downstream/candidate"
target=$(git rev-parse 'refs/downstream/candidate^{commit}')
[[ "$target" == "$advertised" ]] || { echo "Upstream tag moved during fetch" >&2; exit 1; }
if [[ "$tag" == v0.46.2 && "$target" != "$base" ]]; then
    echo "Pinned upstream tag no longer matches the reviewed base" >&2
    exit 1
fi
if [[ "$requested" != personal ]]; then
    git switch --detach "$target"
    git diff --binary --full-index "$base" "$fork" -- . ':!.github' ':!README.md' ':!FORK.md' ':!SECURITY-ROADMAP.md' |
        git apply --3way --index
    git diff --cached --check
fi
echo "Upstream $tag ($target) with downstream changes from $fork" >> "$GITHUB_STEP_SUMMARY"
if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
    printf 'tag=%s\nupstream=%s\ntree=%s\n' "$tag" "$target" "$(git write-tree)" >> "$GITHUB_OUTPUT"
fi
