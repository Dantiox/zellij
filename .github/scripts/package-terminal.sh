#!/usr/bin/env bash
# All inputs are captured from this run. Keep the metadata inside the release tarball.
set -euo pipefail
exec </dev/null
archive=zellij-x86_64-unknown-linux-gnu.tar.gz
info="$RUNNER_TEMP/build-info"
[[ "$(git write-tree)" == "$SOURCE_TREE" ]]
git diff --quiet --
cmp Cargo.lock "$info/Cargo.lock"
git diff --binary --full-index --cached "$UPSTREAM_COMMIT" > "$info/applied.patch"
digest() { sha256sum "$1" | cut -d' ' -f1; }
rustc_version=$(rustc -Vv)
cargo_version=$(cargo -V)
auditor=$(cat "$info/auditor.txt")
patch_hash=$(digest "$info/applied.patch")
lock_hash=$(digest Cargo.lock)
audit_hash=$(digest "$info/audit.json")
binary_hash=$(digest target/release/zellij)
[[ -n "$rustc_version" && -n "$cargo_version" && -n "$auditor" ]]
jq -n --arg repo "$GITHUB_REPOSITORY" --arg commit "$GITHUB_SHA" --arg tree "$SOURCE_TREE" \
    --arg tag "$UPSTREAM_TAG" --arg upstream "$UPSTREAM_COMMIT" \
    --arg delta "$patch_hash" --arg lock "$lock_hash" \
    --arg audit "$audit_hash" --arg auditor "$auditor" \
    --arg rustc "$rustc_version" --arg cargo "$cargo_version" \
    --arg image "$ImageOS" --arg image_version "$ImageVersion" \
    --arg flags "$BUILD_FLAGS" --arg lto "$CARGO_PROFILE_RELEASE_LTO" \
    --arg units "$CARGO_PROFILE_RELEASE_CODEGEN_UNITS" --arg opt "$CARGO_PROFILE_RELEASE_OPT_LEVEL" \
    --arg binary "$binary_hash" --arg event "$GITHUB_EVENT_NAME" \
    --arg run "$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID/attempts/$GITHUB_RUN_ATTEMPT" \
    '{schema:1,repository:$repo,commit:$commit,tree:$tree,run:$run,event:$event,
      upstream:{repository:"zellij-org/zellij",tag:$tag,commit:$upstream},
      sha256:{patch:$delta,lockfile:$lock,audit:$audit,binary:$binary},
      audit_tool:$auditor,rustc:$rustc,cargo:$cargo,runner:{image:$image,version:$image_version},
      build:{flags:$flags,lto:$lto,codegen_units:$units,opt_level:$opt}}' > "$info/BUILD.json"
mkdir dist
tar -czf "dist/$archive" LICENSE.md THIRD_PARTY_LICENSES.md \
    -C "$PWD/target/release" zellij -C "$RUNNER_TEMP" \
    build-info/BUILD.json build-info/applied.patch build-info/Cargo.lock build-info/audit.json
cd dist
sha256sum "$archive" > SHA256SUMS
sha256sum --strict -c SHA256SUMS
hash=$(digest "$archive")
echo "digest=$hash" >> "$GITHUB_OUTPUT"
printf 'Archive SHA-256 `%s`\n' "$hash" >> "$GITHUB_STEP_SUMMARY"
