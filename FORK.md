# Zellij for high-refresh Wayland desktops

This downstream fork targets Linux x86-64. Its goal is to improve frame pacing and limit the privileges of selected components while keeping one terminal workflow for development and system administration.

## Changes relative to upstream v0.46.2

- **Wayland frame pacing.** Recheck the output refresh rate after the first successful buffer swap. Retry on active frames if the compositor has yet to identify the output. Recheck after moves between displays with the same scale. Set `ZELLIJ_REFRESH_DEBUG=1` to print the detected rate and pacing interval. The rate reported by the compositor does not guarantee a particular frame rate.
- **Kitty graphics.** Includes Unicode placeholder placements (`U=1`) from [upstream PR #5878](https://github.com/zellij-org/zellij/pull/5878) at [2586a0d](https://github.com/zellij-org/zellij/commit/2586a0df3f5d4d3405e4a66d61a54827a44d9122). Two downstream fixes preserve other placements when deleting a shared image reference and reject unsupported Unicode placement modes. Both have regression tests.
- **Desktop IPC.** Each graphical connection reader installs a seccomp allowlist after opening any requested recording file. A filter installation error closes that connection. The reader can use existing descriptors. The filter denies opening files by path, creating sockets and starting processes. This requires `libseccomp.so.2` on Linux x86-64.
- **Status widget.** The WASI loader grants only the plugin cache as a preopened directory and omits the server environment for the optional `zjstatus-minute.wasm` widget at its expected location. Other plugins retain their existing defaults.
- **Build.** The desktop build uses the locked dependencies, including bundled SQLite through `rusqlite` 0.41 with caching enabled. The selected Cargo features are `plugins_from_target,terminal` with default features disabled. This excludes the web server.

## Security boundaries

The reader shares memory and file descriptors with other threads. The filter leaves the main UI, CLI, headless client, server and shells outside its scope. It does not authenticate peers or isolate sessions from processes running under the same user account.

The widget rule matches a path suffix. Moving or renaming the widget can bypass the match. The rule neither verifies the plugin's identity nor changes permissions granted through Zellij's plugin API.

## Roadmap

The following work is proposed. Each item needs independent verification before release.

1. **Expand automated checks.** Exercise the reader filter and widget permissions alongside graphics tests. Test multi-window startup, clipboard, recording, session restoration and command exit codes in a disposable desktop. Verify SSH, Git signing and rootless Podman with temporary credentials and isolated fixtures on a compatible runner.
2. **Protect saved state.** Create private session directories and metadata files with modes `0700` and `0600` respectively. Preserve shell umasks and session restoration. Review how command arguments are retained.
3. **Bound IPC resource use.** Review existing size checks and queue limits. Validate lengths before allocation, contain failures to one connection and test large pastes, images and restored sessions.
4. **Evaluate SELinux confinement.** Start with the optional power indicator service. Measure what a policy adds to existing service restrictions and verify that normal desktop use requires no manual profile switches.
5. **Prototype process isolation.** Move parsing into a separate process with minimal inherited descriptors. Validate its output in the receiving process. Measure frame pacing, memory use and input latency at high refresh rates before deciding whether to ship it.

When updating the upstream base, compare each downstream change with upstream behavior. Retire redundant patches only after their regression tests pass. Keep the last working build available for rollback.
