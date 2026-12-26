#!/usr/bin/env bash
# Run outside the source tree so project-local audit configuration cannot hide findings.
set -euo pipefail
exec </dev/null
lock=$(realpath -e "${1:?Cargo.lock required}")
output=$(realpath -e "${2:?output directory required}")
tool=$(realpath -e "${3:?cargo-audit path required}")
cd "$output"
[[ $("$tool" --version) == 'cargo-audit 0.23.0' ]]
args=(audit --file "$lock" --deny unsound --deny yanked)
# JSON mode suppresses some registry connectivity warnings. Keep a verbose pass.
status=0
timeout 240 "$tool" "${args[@]}" --color never >audit.log 2>&1 || status=$?
json_status=0
timeout 120 "$tool" "${args[@]}" --json --no-fetch >audit.json 2>>audit.log || json_status=$?

if ! jq -e '
    (.database["advisory-count"] | numbers > 0) and
    (.lockfile["dependency-count"] | numbers > 0) and
    (.vulnerabilities.count | type == "number") and
    (.warnings | type == "object") and .settings.ignore == []
' audit.json >/dev/null; then
    echo "Audit unavailable: missing or invalid advisory report" >&2
    tail -10 audit.log >&2
    exit 2
fi
jq -r '"RustSec advisories: \(.database["advisory-count"]), dependencies: \(.lockfile["dependency-count"]), vulnerabilities: \(.vulnerabilities.count), unsound: \(.warnings.unsound | length), yanked: \(.warnings.yanked | length), unmaintained: \(.warnings.unmaintained | length)"' audit.json
if jq -e '.vulnerabilities.count + (.warnings.unsound | length) + (.warnings.yanked | length) > 0' audit.json >/dev/null; then
    echo "Dependency findings require review" >&2
    jq -r '(.vulnerabilities.list[], .warnings.unsound[]?, .warnings.yanked[]?) | [.package.name, .package.version, (.advisory.id // "yanked")] | @tsv' audit.json >&2
    exit 1
fi
if (( status != 0 || json_status != 0 )) ||
   grep -Ei "couldn.t (check if the package is yanked|update crates.io index)" audit.log >&2; then
    echo "Audit incomplete: check advisory and registry access" >&2
    exit 2
fi
