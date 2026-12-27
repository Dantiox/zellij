# Linux x86-64 reader experiment

This Cargo example exercises the local protobuf reader without opening a session, connecting to a display or reading a recording. The terminal does not link or launch the example. It requires Linux close_range with CLOSE_RANGE_CLOEXEC, procfs and the desktop build's libseccomp dependency. Run from the repository root as an unprivileged user.

```bash
set -euo pipefail
exec </dev/null
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_OPT_LEVEL=2
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
timeout 1200 cargo build --locked --release -p zellij-utils --features plugins_from_target --example reader_lab
lab="${CARGO_TARGET_DIR:-target}/release/examples/reader_lab"
timeout 30 "$lab" check
for mode in thread process process thread thread process process thread; do
    for hz in 60 120; do
        timeout 30 "$lab" "$mode" "$hz"
    done
done
```

## Boundary

Both modes receive the same length-prefixed protobuf fixtures over a one-way pipe. Both install the desktop reader filter before reading, convert the envelope to a server message and accept only a structured render frame. The thread returns an owned byte vector over a bounded channel. The process runs a fresh copy of the example with an empty environment, working directory /, two anonymous pipes and stderr on /dev/null. Before exec, the child marks all descriptors above 2 close-on-exec. Any extra descriptor left at startup causes setup to fail. The process receives no session socket, clipboard, recording handle or Wayland connection. It retains the user's UID and SELinux context.

The thread uses the production receive limits. The experimental helper reuses a fixed buffer for a protobuf body up to 256 KiB plus 16 bytes of envelope overhead. It decodes the message and checks that its last bytes equal the decoded frame. A valid protobuf with other fields after the frame may fail this check. This restriction is specific to the experiment.

The parent retains one immutable input at a time. The only reply is the nonzero frame length as a little-endian 32-bit integer. The parent checks the 256 KiB limit, bounds the suffix within the body, compares every byte with the known fixture, decodes the structured frame and checks its dimensions. A live client would lack the fixture and would need to account for the original input buffer and socket read.

The check rejects mismatched lengths, oversize replies and incomplete bodies. It starts two helpers, verifies their effective capability mask, no-new-privileges bit and seccomp mode, kills one, checks EOF and reaping, then requires another full frame from the survivor. An external timeout bounds the experiment including blocked pipe operations.

## Interpreting the numbers

Each run warms up for 20 frames and times 360 more. Nine out of ten messages update one row. The tenth updates all 56 rows at 180 columns. The sender waits for validation, then sleeps for the rest of the nominal period. Latency runs from the first write through validation, excluding the sleep. Over-budget counts have no visibility into the compositor or keyboard. This closed loop cannot measure backlog under load.

A real integration would need independent validation without a known fixture, lifecycle deadlines, routing for other message types, and a way to keep the duplex session socket out of the helper. The structured frame parser remains in the parent. See the [experiment results](../../../SECURITY-ROADMAP.md#r6).

## Optional Wayland timing probe

This local test requires a compositor with layer shell and presentation feedback using CLOCK_MONOTONIC. It shows a translucent 1×1 surface in the top right with an empty input region and no keyboard focus. It does not change the display mode. Only the separate C probe connects to Wayland. The reader example needs no Wayland development libraries.

Build the Rust example above first. The probe uses Clang, pkg-config, wayland-client, wayland-scanner and the Wayland protocol XML files from Cargo's registry cache. To supply other local XML directories, set STABLE_XML_DIR to the directory holding presentation-time and xdg-shell, and WLR_XML_DIR to the directory holding wlr-layer-shell-unstable-v1.xml. SANITIZE=1 builds the C code with address and undefined behavior checks.

```bash
set -euo pipefail
exec </dev/null
out=$(mktemp -d)
lab="${CARGO_TARGET_DIR:-target}/release/examples/reader_lab"
bash zellij-utils/examples/reader_lab/build-presentation.sh "$out/present"
for mode in thread process; do
    for hz in 60 120; do
        timeout 20 "$lab" "$mode" "$hz" --markers |
            timeout 25 "$out/present" > "$out/$mode-$hz.csv"
    done
done
printf 'Measurements in %s\n' "$out"
```

Marker mode uses absolute deadlines. After each validated reply it sends one little-endian 64-bit timestamp sampled just before writing the request. The probe commits one pixel update for each marker and waits for compositor feedback. Ignore IDs 0–19 for warm-up. Count state −1 as discarded. For state 1, subtract start_ns from presented_ns for the full test path, or send_ns from presented_ns for the commit-to-presentation interval. Differences between successive presentation times show cadence. A marker includes interprocess scheduling and the probe's Wayland round trip can delay subsequent commits. This test excludes keyboard events, terminal text rendering and GPU work by Zellij.
