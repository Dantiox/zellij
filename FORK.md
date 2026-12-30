# Zellij for high-refresh Wayland desktops

This downstream fork targets Linux x86-64. Its goal is to improve frame pacing and limit the privileges of selected components while keeping one terminal workflow for development and system administration.

## Changes relative to upstream v0.46.2

- **Wayland frame pacing.** Recheck the output refresh rate after the first successful buffer swap. Retry on active frames if the compositor has yet to identify the output. Recheck after moves between displays with the same scale. Set `ZELLIJ_REFRESH_DEBUG=1` to print the detected rate and pacing interval. The rate reported by the compositor does not guarantee a particular frame rate.
- **Kitty graphics.** Includes Unicode placeholder placements (`U=1`) from [upstream PR #5878](https://github.com/zellij-org/zellij/pull/5878) at [2586a0d](https://github.com/zellij-org/zellij/commit/2586a0df3f5d4d3405e4a66d61a54827a44d9122). Two downstream fixes preserve other placements when deleting a shared image reference and reject unsupported Unicode placement modes. Both have regression tests.
- **Linux peer identity.** Both ends of session and desktop control connections require the same effective UID. When the SELinux control file is visible, the full peer socket context must also match the local context. Watch mode is read-only from the first watch request. Programs sharing the UID and context can still open separate control connections. See [IPC permissions](SECURITY-ROADMAP.md#linux-peer-identity-and-routing).
- **Local IPC limits.** The shared protobuf reader and writer accept up to 256 MiB per body. Larger sends fail and refused reads close the connection, including when using older peers. Bulk data queued for one client also has a 256 MiB limit. Only the assigned client can answer a pending host query, once. Host terminal events require a connection opened as an interactive participant and dispatched by the router. See [measurements and scope](SECURITY-ROADMAP.md#r4).
- **Desktop IPC.** Each graphical connection reader installs a seccomp allowlist after opening any requested recording file. A filter installation error closes that connection. The reader can use existing descriptors. The filter denies opening files by path, creating sockets and starting processes. This requires `libseccomp.so.2` on Linux x86-64.
- **Status widget.** The WASI loader grants only the plugin cache as a preopened directory and omits the server environment for the optional `zjstatus-minute.wasm` widget at its expected location. The host also limits its API calls to making the pane non-selectable, subscribing to timer events and scheduling a timer. Only bounded CLI power updates reach its pipe handler. Other plugin locations retain their existing defaults.
- **Saved sessions on Linux.** Per-session snapshot directories and files are private to the owner. Existing snapshots are restricted on save. Each changed file is replaced atomically. New session indexes start private before SQLite creates the write-ahead log. See [R2](SECURITY-ROADMAP.md#r2) for cache path requirements and limits.
- **Build.** The desktop build uses the locked dependencies, including bundled SQLite through `rusqlite` 0.41 with caching enabled. The selected Cargo features are `plugins_from_target,terminal` with default features disabled. This excludes the web server.

## Security boundaries

The reader shares memory and file descriptors with other threads. The filter leaves the main UI, CLI, headless client, server and shells outside its scope. It does not authenticate peers or isolate sessions from processes running under the same user account.

The widget rule matches a path suffix. Moving or renaming the widget can bypass the match. This rule grants no trust to a file at that location. Even cached permissions cannot expand the widget's command set. The cache remains writable. A general-purpose zjstatus plugin with the same path will lose functions such as running commands. Use this path only for the minute clock and power indicator.

On Linux the external sensor service can wake the widget through the cache alone. After atomically replacing `status`, rename an empty file to `refresh` in the same folder to request an immediate update. A routine sample needs only the status write. A collector using this protocol needs no session socket. The widget policy does not sandbox the external service or authenticate sensor values. See [the indicator boundary](SECURITY-ROADMAP.md#indicator-boundary).

## Roadmap

See the [NIST security roadmap](SECURITY-ROADMAP.md) for priorities, control mappings, acceptance tests and release criteria. The desktop reader, widget WASI access and Kitty placement tests run before packaging. Snapshot and index tests also run under two umasks. The release workflow records the inputs and signs pushes to the personal branch. CI also checks interrupted IPC reads, byte accounting, slow queues and large messages. See the [cache notification measurements](SECURITY-ROADMAP.md#cache-notification-measurements) for widget latency. The [SELinux pilot and resume tests](SECURITY-ROADMAP.md#r5) cover an enforcing guest and physical suspend. Hardware wakeup attribution remains open. Track progress in the roadmap alongside the implementing commits.

When updating the upstream base, compare each downstream change with upstream behavior. Retire redundant patches only after their regression tests pass. Keep the last working build available for rollback.

## Build and update workflow

Use [Linux terminal build](https://github.com/Dantiox/zellij/actions/workflows/terminal.yml) on the default branch `personal`. The branch `main` is the initial upstream snapshot. Pull requests and pushes to `personal` build the checked-out revision. The manual **Run workflow** button also offers a check for newer stable releases.

Every Tuesday at 04:37 UTC, Actions checks the latest stable release from `zellij-org/zellij`. When a newer version is available, a disposable checkout applies the downstream source delta using a three-way merge. The job stops on conflicts, lockfile drift or test failure. A successful candidate remains a review artifact. No job can push commits, tag a release or install software on a workstation. The next weekly check retries until the base is updated. Check the Actions tab if scheduled workflows are paused due to repository inactivity.

Each successful build produces a 30-day Actions ZIP containing a Linux x86-64 archive and SHA-256 checksum. The archive includes the binary, license notices and a `build-info` directory. Its manifest records the upstream and downstream commits, source tree, build profile, runner image, tool versions, run URL and file hashes. The accompanying patch is the complete difference from the selected upstream commit. The directory also includes the audited lockfile and RustSec report.

### Verify a personal build

Only pushes to `Dantiox/zellij` on `refs/heads/personal` enter the dedicated GitHub attestation job. The signing job receives the archive digest and never executes the binary. Pull requests, manual runs and scheduled update candidates are unsigned. The public Sigstore transparency log is permanent. Attestation identifies the workflow producing a digest. It does not certify the safety of the source or dependencies.

Use a reviewed copy of this repository, a current authenticated GitHub CLI, jq, unzip and GNU coreutils. Choose the full commit hash independently from the reviewed branch. Use the numeric artifact ID from the download URL of the Linux build and the **original ZIP** from GitHub Actions. Never run verification code taken from the downloaded archive.

```bash
set -euo pipefail
bash .github/scripts/verify-build.sh "$artifact_id" "$reviewed_commit" "$downloaded_zip"
```

The verifier checks the GitHub run, repository, branch, workflow, original ZIP digest, inner archive attestation and manifest hashes. Keep the separately downloadable `zellij-attestation-*` bundle with the archive for long-term verification. After Actions artifacts expire, the following verifies the retained tarball with its saved bundle and the expected workflow identity.

```bash
set -euo pipefail
gh attestation verify zellij-x86_64-unknown-linux-gnu.tar.gz \
  --bundle zellij.sigstore.json --repo Dantiox/zellij \
  --signer-workflow Dantiox/zellij/.github/workflows/terminal.yml \
  --source-ref refs/heads/personal --source-digest "$reviewed_commit" \
  --deny-self-hosted-runners
```

Keep a known working binary and its matching source outside Actions before promotion. Verify their hashes and test rollback with a disposable launcher. The workflow never changes a workstation installation.

### Build locally

The runner uses Ubuntu 24.04 and Rust 1.100.1. Runtime libraries include glibc and libseccomp. For a local build with the same profile and the development libraries listed in [the workflow](.github/workflows/terminal.yml), run:

```bash
set -euo pipefail
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_PROFILE_RELEASE_OPT_LEVEL=2
cargo build --locked --release --no-default-features --features plugins_from_target,terminal --bin zellij
target/release/zellij --version
```

The [reader experiment](zellij-utils/examples/reader_lab/) includes an opt-in Linux x86-64 broker for native render frames. It requires both the `experimental-reader-broker` build feature and an explicit helper path in `ZELLIJ_EXPERIMENTAL_READER_LAB`. The shipped desktop keeps the filtered reader thread and omits the experimental feature. See the [R6 trials and remaining checks](SECURITY-ROADMAP.md#r6) before considering a change to the default.

The optional status widget and host services are outside this source tree. No personal configuration is required to build the terminal.

## Maintenance

1. Keep downstream changes in focused commits. Record their scope, tests, limitations and related upstream work in this file.
2. On each new release, review the candidate diff, including dependency changes. Recheck upstream fixes before retaining local patches. Review the terminal, plugins and lockfile even after a clean merge.
3. When promoting a new upstream base, update the version references in the README, this file and the workflow, and the pinned base commit in `.github/scripts/prepare-upstream.sh`. Test the script on a fresh checkout of the fork against that tag. It switches branches and is intended only for disposable clones.
4. Verify the roadmap after each change. Keep proposals separate from shipped behavior. Do not commit machine-specific settings, credentials, terminal logs or saved sessions.
