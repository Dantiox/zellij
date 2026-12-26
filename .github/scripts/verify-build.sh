#!/usr/bin/env bash
# Verify a downloaded Actions ZIP against GitHub and an independently chosen commit.
# No artifact code is executed or extracted into the working tree.
set -euo pipefail
exec </dev/null
repo=Dantiox/zellij
workflow=.github/workflows/terminal.yml
id=${1:?expected an Actions artifact ID}
commit=${2:?expected the full reviewed fork commit}
zip=$(realpath -e "${3:?expected the original ZIP file}")
[[ "$id" =~ ^[0-9]+$ && "$commit" =~ ^[0-9a-f]{40}$ && -f "$zip" ]]
api() { timeout 45 gh api --hostname github.com "repos/$repo/actions/$1"; }
artifact=$(api "artifacts/$id")
run=$(jq -er --arg sha "$commit" '
    select(.expired == false and .name == ("zellij-linux-x86_64-personal-" + $sha)
       and .workflow_run.head_sha == $sha
       and .workflow_run.repository_id == .workflow_run.head_repository_id)
    | .workflow_run.id | numbers' <<< "$artifact")
[[ "$run" =~ ^[0-9]+$ ]]
api "runs/$run" | jq -e --arg sha "$commit" --arg repo "$repo" --arg workflow "$workflow" '
    .path == $workflow and .repository.full_name == $repo and .head_repository.full_name == $repo
    and .event == "push" and .head_branch == "personal" and .head_sha == $sha
    and .status == "completed" and .conclusion == "success"' >/dev/null
expected=$(jq -er '.digest | select(test("^sha256:[0-9a-f]{64}$"))' <<< "$artifact")
actual=$(sha256sum < "$zip" | cut -d' ' -f1)
[[ "sha256:$actual" == "$expected" ]] || { echo "Actions ZIP digest mismatch" >&2; exit 1; }
tmp=$(mktemp -d)
name=zellij-x86_64-unknown-linux-gnu.tar.gz
trap 'unlink "$tmp/$name" 2>/dev/null || true; rmdir "$tmp"' EXIT
timeout 60 unzip -p "$zip" "$name" > "$tmp/$name"
hash=$(sha256sum < "$tmp/$name" | cut -d' ' -f1)
[[ "$(unzip -p "$zip" SHA256SUMS)" == "$hash  $name" ]]
timeout 90 gh attestation verify "$tmp/$name" --repo "$repo" \
    --signer-workflow "$repo/$workflow" --source-ref refs/heads/personal \
    --source-digest "$commit" --deny-self-hosted-runners
manifest=$(tar -xOzf "$tmp/$name" build-info/BUILD.json)
jq -e --arg repo "$repo" --arg sha "$commit" --arg run "$run" '
    .schema == 1 and .repository == $repo and .commit == $sha and .event == "push"
    and (.run | startswith("https://github.com/" + $repo + "/actions/runs/" + $run + "/attempts/"))
    and .upstream.repository == "zellij-org/zellij"' <<< "$manifest" >/dev/null
for entry in binary:zellij patch:build-info/applied.patch lockfile:build-info/Cargo.lock audit:build-info/audit.json; do
    actual=$(tar -xOzf "$tmp/$name" "${entry#*:}" | sha256sum | cut -d' ' -f1)
    [[ "$actual" == "$(jq -er --arg key "${entry%%:*}" '.sha256[$key]' <<< "$manifest")" ]]
done
printf 'Verified %s at %s, run %s, archive SHA-256 %s\n' "$repo" "$commit" "$run" "$hash"
