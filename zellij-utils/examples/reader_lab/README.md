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

The only reply is a little-endian 32-bit length followed by frame bytes. The parent permits one request in flight. Before resizing its reusable buffer it checks the exact expected length and a 256 KiB ceiling. It checks every byte against the known fixture, decodes the structured frame and verifies its dimensions. The ceiling applies to replies in this experiment. Incoming protobufs use the fork's existing receive limits.

The check rejects mismatched lengths, oversize replies and incomplete bodies. It starts two helpers, verifies their effective capability mask, no-new-privileges bit and seccomp mode, kills one, checks EOF and reaping, then requires another full frame from the survivor. An external timeout bounds the experiment including blocked pipe operations.

## Interpreting the numbers

Each run warms up for 20 frames and times 360 more. Nine out of ten messages update one row. The tenth updates all 56 rows at 180 columns. The sender waits for validation, then sleeps for the rest of the nominal period. Latency runs from the first write through validation, excluding the sleep. Over-budget counts have no visibility into the compositor or keyboard. This closed loop cannot measure backlog under load.

A real integration would need independent validation without a known fixture, lifecycle deadlines, routing for other message types, and a way to keep the duplex session socket out of the helper. The structured frame parser remains in the parent. See the [experiment results](../../../SECURITY-ROADMAP.md#r6).
