# Security roadmap for the Linux desktop fork

This plan uses [NIST SP 800-53 Rev. 5, release 5.2.0](https://csrc.nist.gov/pubs/sp/800/53/r5/upd1/final) to select security objectives and [NIST SP 800-218, SSDF 1.1](https://csrc.nist.gov/pubs/sp/800/218/final) to guide development and release checks. The implementation choices and acceptance criteria below belong to this fork. No compliance assessment has been performed.

**Working rule.** Protect the existing behavior with repeatable tests before changing permissions or IPC. Keep one launch path for normal use and administration. A change that requires switching profiles to use SSH, Git, containers or system administration fails the compatibility check.

## Baseline and limits

At [83aa522](https://github.com/Dantiox/zellij/commit/83aa522a9e7d57877fe618ada5339b55e1d02bff), Linux x86-64 graphical IPC readers have a thread-local seccomp filter. Threads still share memory and descriptors. The widget restriction depends on a path suffix and covers WASI resources, plugin commands, events and incoming pipes. The desktop build excludes the web server. See [current behavior](FORK.md#security-boundaries).

The [workflow](.github/workflows/terminal.yml) tests the filter in isolation, builds with a locked dependency graph, checks the version and libseccomp linkage, and packages a checksum. A successful build alone leaves desktop behavior, peer authorization and publisher identity unverified.

| Order | Proposed work | NIST SP 800-53 | Status |
| --- | --- | --- | --- |
| [R1](#r1) | Regression tests for shipped restrictions | SA-11, AC-6 | Tests added |
| [R2](#r2) | Private saved sessions | SC-28, AC-3 | Linux snapshots and index tested |
| [R3](#r3) | Release provenance and dependency review | SI-7, SI-2 | Verification workflow added |
| [R4](#r4) | Bounded IPC and authorization review | SI-10, SC-5, AC-3 | Partial |
| [R5](#r5) | SELinux pilot for the optional indicator | AC-6, CM-7 | Research |
| [R6](#r6) | Separate IPC parser process | SC-39, SC-3 | Synthetic prototype |

## R1

**Test the production reader path.** SSDF PW.8. A standalone filter test can stay green when a refactor stops calling the filter. Exercise the actual reader initialization with a disposable connection and a recording file. Keep the existing isolated test for fast feedback.

- [x] Verify two concurrent desktop connections start restricted readers before consuming messages. Confirm existing channel traffic and recording still work. Verify denial of a new file open and socket creation on the reader, with a successful control operation on the main thread.
- [x] Simulate filter setup failure in a test fixture. Require that connection to close before reading data. Keep the other window usable.
- [x] Run a synthetic WASI fixture with temporary directories and a cache marker. Check the environment count without reading its values. Verify cache access and absence of host, data, temporary directory and inherited environment access for the selected widget. Include an ordinary plugin as a control.
- [x] Run both Kitty placement regressions. Save test names, counts and results. Fail if a renamed test filter selects zero tests.

Run `bash .github/scripts/test-downstream.sh` from the repository root with Wayland or X11 available. CI uses Xvfb. The driver requires each exact test name to pass, including the desktop test which is otherwise ignored on headless systems.

The [reader fixture](zellij-terminal/src/window/reader_tests.rs) uses the production thread launcher and window proxies with local test peers. The failure fixture injects a setup error through the sink interface. It does not force the kernel to fail. Rendering two visible windows remains on the promotion checklist. The [WASI probe](zellij-server/src/plugins/plugin_loader/widget_tests.rs) checks the real loader with a small guest module.

## R2

**Reduce disclosure of saved commands, arguments and paths.** SSDF PW.9. The Linux [snapshot writer](zellij-server/src/background_jobs/private_state.rs) handles metadata, layout and optional pane content files. Session IDs and file names must each be one path component. The configured cache path's ancestors are trusted. Directory lookups below the cache root use open descriptors and reject symbolic links. The writer refuses foreign owners, nonregular files and multiple hard links. A symlink in place of the cache root or a session directory prevents saving. Errors are logged.

- [x] Create per-session directories and regular snapshot files with modes 0700 and 0600 or stricter. Preserve the shell umask. Narrow permissions on owned state as it is saved, including unchanged snapshots.
- [x] Test creation and updates under umasks 0022 and 0077, legacy session IDs, layout parsing, stable inode and modification time for unchanged data, and rejected links in an isolated cache.
- [x] Run a local release build in a disposable two-tab session. Save, stop and restore it. Check pane geometry, modes on disk and that a shell can still run an allocator compatibility wrapper. This desktop check is separate from CI.
- [x] Check [index creation](zellij-utils/src/session_index.rs) with the first connection still open. A clean database under umask 0022 previously left its first WAL at 0644. Publish the empty database at 0600 before SQLite opens it. Check the database, WAL and SHM under both masks, legacy schema upgrades, backfill, parent aliases and simultaneous connections.
- [x] Review [command serialization](zellij-utils/src/session_serialization.rs). Command names, arguments and paths can be saved as plain text. The serializer sets `start_suspended true` for command panes. The CLI provides an explicit `--force-run-commands` override. [Screen capture](zellij-server/src/screen.rs) defaults to off. Recheck these choices on upstream updates.
- [x] Write changed snapshot files privately in the same directory, sync and rename them, then sync the directory. Test a failure before rename. Preserve the age of an existing layout using the modification time of an empty private `.layout-created` marker on the first replacement. Listings and index backfill use the original layout timestamp if there is no marker.

**Limits.** Publication is atomic per file. A crash between updates can leave files from different saves or a private `.pending-*` file. No bulk migration runs. Dormant snapshots keep their old modes until saved. The index opener checks the main file and leaves the lifecycle of active WAL and SHM files to SQLite. Existing sidecars from an older process may retain their original modes until SQLite recreates them. Configured cache parents must be trusted. The modes restrict other accounts. Other processes under the same UID retain access. Plugin data and recordings are outside this scope.

## R3

**Make a candidate traceable to its inputs.** SSDF PS.2, PS.3 and RV.1. A checksum delivered with an archive can detect corruption. A compromised publisher could replace both.

- [x] Record the upstream tag, resolved commit, fork commit, staged tree and exact delta, lockfile, compiler, profile and runner image. Compare the advertised tag with the fetched commit and enforce the reviewed base pin. This checks consistency, not a maintainer signature.
- [x] Verify the pinned cargo-audit 0.23.0 release archive by SHA-256 before use. Audit the selected lockfile outside the source directory. Stop on vulnerabilities, unsound or yanked packages, unavailable data or invalid reports. Unmaintained packages are reported for review. No advisory exceptions are configured. Any exception requires a rationale and review date.
- [x] Restrict [attestation](FORK.md#verify-a-personal-build) to a fresh GitHub-hosted job on pushes to the personal branch. Other jobs have read-only repository access. The workflow attests the inner tarball including its build evidence.
- [x] Keep the previous reviewed binary with matching source and hashes in local storage. Rehearse switching back in a disposable directory and check configuration parsing. Repeat this before each promotion.

The build job controls the artifact bytes and the digest it submits. Review workflow changes as carefully as code changes. A signature alone cannot establish that the builder or dependency sources were uncompromised. Verify with a modified file and an unexpected producer whenever the signing policy changes.

## R4

**Keep one faulty connection from exhausting resources or gaining extra authority.** SSDF PW.1 and PW.8. First map GUI, CLI, server and widget channels, their allowed operations, existing limits and failure handling. Record which checks already exist.

- [x] Measure text, inline graphics, recordings and restores. Limit the encoded body before allocation and share a receive budget across connections in each process.
- [x] Check interrupted reads, the small-message reserve, queue isolation and budget recovery in unit tests.
- [x] Use isolated reader and queue fixtures to check the receive reserve, incomplete reads, independent progress and accounting after shutdown.
- [ ] Exercise the combined behavior in two disposable sessions with a slow consumer. Measure peak resident memory, responsiveness and cleanup separately from the byte counters.
- [x] Document socket ownership and current routing. Require matching Linux peer credentials, keep watcher routing read-only during registration and test ordinary CLI attribution.
- [x] Limit the minute widget to clock operations and bounded power updates. Test existing grants and ordinary plugin behavior separately.
- [x] Compare SELinux contexts on Linux session and desktop sockets, including the asynchronous shutdown client. Test matching sockets and synthetic domain and category mismatches.
- [ ] Evaluate narrower per-operation rights for same-user clients while preserving CLI automation, session discovery, pane mirrors and the optional widget.

### Measurements and limits

A local sample of 150 render frames from 14 recordings at 120×40 had an estimated largest wire message of 102,960 bytes. A disposable two-tab session at 180×56 reached 203,205 bytes during recording and restore. The CI fixtures round-trip a 4 MiB UTF-8 paste (4,194,329 wire bytes) and inline 1920×1080 RGBA (8,294,503 bytes). These samples cover common cases. A 100 MiB image can take over 133 MiB in base64, so the body ceiling leaves extra room for graphics and metadata. A frame combining multiple images can still exceed it.

| Resource | Limit and behavior |
| --- | --- |
| Local synchronous protobuf body | 256 MiB in each direction. A refused read ends the connection because the body is still unread. A refused send returns an error before writing the header. |
| Encoded bodies being read or decoded | 512 MiB per process. Bodies over 256 KiB start with a 256 KiB chunk, grow after each successful read and cannot use the last 8 MiB. Any small message can use the reserve. |
| Server queue per client | 5,000 messages or 256 MiB of tracked bulk capacity, whichever fills first. Render data, text, mirror payloads and preview contents count toward this threshold. The existing slow-client disconnect policy applies. |

The counter tracks requested buffer bytes and releases them on return or error. Allocator overhead, temporary reallocations, decoded objects, outgoing serialization, socket buffers and other queue metadata remain outside it. Each outbound queue has its own allowance. Total memory still depends on client count. Separate control protocols and peer authorization remain outside this change.

### Regression coverage

The [reader tests](zellij-utils/src/ipc/framing.rs) interrupt a read after its first 256 KiB chunk. During the retry a second reader decodes a small message against the same counter. EOF releases the first reader’s charge. Another fixture starts with a partially occupied counter and varies available capacity by one byte. It checks where reading stops and verifies that a decode error also releases the charge.

The [queue test](zellij-server/src/unit/os_input_output_tests.rs) fills a two-slot queue’s byte allowance with one short string that retains spare capacity. A second queue continues delivering messages through repeated refusals. A control message fills the last slot. After the sender closes, the receiver drains in order and both counters reach zero. These tests use small allocations and deterministic interleaving. They do not measure scheduling or total process memory.

### Linux peer identity and routing

The socket directory comes from `ZELLIJ_SOCKET_DIR`, the runtime directory or a per-UID temporary directory, followed by the protocol version directory. Launchers request mode 0700 on the version directory. A server uses a lock to coordinate binding and requests mode 01700 on its session socket on a best-effort basis. Session IDs identify sockets independently of display names.

Linux clients check the connected endpoint before sending data, including the asynchronous shutdown path. Session and desktop control listeners check the accepted endpoint before dispatch. The existing interprocess library reads [SO_PEERCRED](https://man7.org/linux/man-pages/man7/unix.7.html). Missing credentials, lookup errors and a different effective UID cause refusal. The check runs once per connection. It does not identify a particular executable or authenticate each subsequent user of a passed file descriptor.

When `/sys/fs/selinux/enforce` is visible, the process caches its own context from `/proc/thread-self/attr/current` on first use. Both endpoints compare the full byte string with [SO_PEERSEC](https://man7.org/linux/man-pages/man2/SO_PEERSEC.2const.html) on the connected socket. Only an optional trailing NUL is ignored. A failed lookup, an empty label or a label over the 4096-byte buffer closes the connection. This application check also applies in permissive mode. A missing SELinux control file leaves the UID check in place. A peer may have a socket label assigned by policy.

| Connection | Behavior after the peer check |
| --- | --- |
| Status, attention and preview | The initial query can be answered before normal client registration. Pane mirrors have a separate handler. |
| Interactive client or CLI | The normal router handles actions. The CLI flag determines attribution, including fallback to the active client. It grants no proof of identity. |
| Watcher | The router remembers the first watch request while the main loop processes registration. It still checks web sharing for web watchers. Only watcher viewport size, rendering negotiation, frame acknowledgments and local exit keys are handled thereafter. |
| Desktop app control | Accepted command and push streams use the same peer checks. The session watcher policy applies only to the session router. |

Commands inside a pane retain their existing filesystem, network and privilege settings. A direct Zellij connection as another user, including root or a container with a different mapped UID, can fail even with a shared socket path. A client running under a different SELinux domain or category range can also lose direct access. This matters for explicit socket sharing with sandboxes. Same-user programs with the same label and socket access can still open a new interactive or CLI connection. This rule does not contain a compromised process running as the session owner.

## R5

**Assess the cost and benefit of a dedicated SELinux domain.** The optional indicator lives outside this repository. Run the pilot in a disposable enforcing VM with a synthetic cache. Compare against existing systemd restrictions first.

### Indicator boundary

The optional WASM view and the host collector have different roles.

- **WASM view.** The server checks the suffix `zellij/plugins/zjstatus-minute.wasm`. It allows only `SetSelectable(false)`, a timer-only subscription and timeouts from 20 ms to 61 seconds. Only timer events pass the event gate. CLI pipe updates require the name `zjstatus`, no arguments and the prefix `zjstatus::pipe::power::` followed by 1–32 bytes. The view validates the display characters. The filter neither authenticates the sender nor limits the number of timers.
- **Host collector.** The current external helper reads battery and adapter state from power_supply, temperature from hwmon and a runtime estimate via UPower on the system bus. It listens for udev power events and replaces the widget's status cache on disk. The original helper lists sessions and sends CLI pipe messages on power changes. Those CLI connections have ordinary session authority. The isolated collector variant only writes the cache and has no CLI dependency.

### Linux cache notifications

1. Atomically replace `status` with the latest reading. On startup, a manual refresh or a power state change, also rename an empty temporary file to `refresh` within the same directory.
2. One non-recursive directory watcher per active cache path in each server process listens for a rename to `refresh`. Regular status updates and marker reads do not wake the widget. Multiple views share the watcher and track changes independently. The final view releases the watcher.
3. A signal completes the existing timer early. The widget reads its WASI cache and calculates the next minute boundary again. No additional event subscription or timer chain is needed. If watching fails, the cache directory is replaced, or an event is lost, the minute timer remains the fallback. Older servers using a cache-only collector receive periodic updates only.

An isolated Linux trial used a private PID namespace and a masked home and user runtime directory. Only the helper binary and its writable cache were bound back into view. The service retained netlink for udev and Unix sockets for the system bus. This is a local service configuration outside the fork. The server change alone does not restrict another process running as the same user.

- [x] Identify the required sensor reads, power events, cache writes and session notifications.
- [x] Deliver cache change notifications without session socket access and keep minute ticks as a fallback. Verify a power update and a subsequent minute tick in a recorded headless session.
- [x] Estimate latency from repeated cache notifications to recorded frames.
- [x] Measure the cache watcher’s idle thread activity and test a paused reader with pending notifications.
- [ ] Measure hardware wakeups and time to the first fresh frame after real suspend with the resume hook active.
- [x] In a disposable service sandbox check that the SSH directory, unrelated home markers and session socket directory are hidden while sensor reads and cache updates work.
- [ ] Test startup, suspend, resume, updates and removal. Review denials individually. Keep the login mapping unchanged. Drop the proposal if it requires recurring manual policy edits or adds no measurable restriction.

### Cache notification measurements

Two Linux headless runs of `a7d3c26` at 180×56 each applied 12 distinct synthetic readings 200 ms apart. Each update replaced the status file, sampled the monotonic clock and renamed the refresh marker. The first recorded frame containing each reading gave a median delay of 5.4 ms in the first run and 5.2 ms in the second. All 24 readings appeared within approximately 6 ms. The second run overlapped a separate two-tab save and restore.

Recording start was estimated by polling for file creation with a sampling interval around 0.2 ms. The measurement excludes hardware detection, collector processing and display presentation. Five threads matched the notification thread name. Their voluntary context switch counts over 65 idle seconds ranged from 1 to 65. Those counts cannot identify hardware wakeups or establish a battery life change.

### Idle and resume checks

A follow-up run located the server watching the disposable cache by its inotify descriptor and directory inode. A burst of 12 writes identified one notification thread among five. Only that thread responded consistently to three more batches each of status writes, marker renames and paired writes. Over 125 seconds without injected changes it accumulated two voluntary context switches and 129 µs of CPU time. The measurement covers the watcher thread alone.

On battery, the external collector's systemd control group used 71.3 ms of CPU time in 128 seconds, about 0.056% of one logical CPU. This short sample includes its child processes. Neither CPU time nor whole-machine discharge isolates the widget’s energy cost.

In a separate headless run the test stopped just its own server, published three distinct readings, and resumed it. The next recorded status showed the latest reading about 7 ms after continuation. An older sample was ignored, a further notification worked and a final write without a notification appeared on the next minute tick. The [CI fixture](zellij-server/src/plugins/widget/wakeup.rs) also checks that a delayed view consumes one pending change after another view has received three. A process pause leaves system clocks running and does not reproduce system sleep.

For a Sway installation that already runs [swayidle](https://man.archlinux.org/man/swayidle.1.en) with logind support and a user service whose reload action refreshes both cache files, this optional line in `~/.config/swayidle/config` requests a sample on resume.

```text
after-resume '/usr/bin/systemctl --user --no-block reload zellij-power.service'
```

A local parser check registered the new hook alongside the lock and unlock handlers. Running the reload command separately replaced both files within 100 ms in one trial and kept the collector PID unchanged. The collector also survived one real suspend before the hook was installed. The full path from logind to the first recorded frame still needs a real suspend test.

The existing idle manager reads the configuration on its next start. The user service must already be running. This adds no recurring timer and requires no session socket access. The collector and desktop configuration remain external to the fork.

## R6

**Evaluate isolating the parser address space.** SSDF PW.1 and PW.2. Compare a prototype with the existing reader on identical hardware and workloads.

- [x] Specify the synthetic helper’s descriptors, privileges and reply format. Validate its output in the parent. Check that an independent helper continues after the first exits abnormally.
- [ ] Design the production broker and test window and shell continuity with disposable sessions.
- [x] Measure the isolated transfer path and compositor feedback for a one-pixel test surface on a 120 Hz display.
- [ ] Record baseline and candidate p50/p95/p99 frame times, input latency, CPU time, peak memory and idle wakeups at 60 and 120 Hz. Measure actual presentation separately from the compositor's advertised refresh rate.
- [x] Set preliminary limits from repeated synthetic runs and keep the prototype off the default path.
- [ ] Establish end-to-end limits from repeated desktop measurements before changing the default reader.

### Render envelope experiment

The [reader example](zellij-utils/examples/reader_lab/) compares the existing reader with a separate process using the same protobuf conversion and Linux x86-64 seccomp code. It accepts synthetic render messages through a one-way pipe. A child process receives no session, Wayland or recording descriptor. The original process prototype returned length-prefixed frame bytes. The current version returns a checked length. The parent validates the corresponding suffix of its own message against a known fixture and decodes the structured frame. CI checks the helper configuration, reply bounds and independent progress after terminating one of two helpers. The production terminal continues using the restricted thread.

In the desktop client, the sender and receiver share a duplex session connection. Passing a duplicate to the child would also give it a path to send commands. A future design must keep peer checks, session ownership, clipboard policy, host replies, recording, window routing and frame acknowledgments in the parent. The parent must validate replies without a fixture, handle timeouts and terminate only the affected connection on failure. Resuming parsing midstream after a failed helper could lose prefetched bytes.

### Initial synthetic measurements

Three initial thread runs at each rate established the baseline. Before the first process run we selected exploratory limits of 0.5 ms added p99 latency, 25% added CPU time, 16 MiB added summed resident memory and zero samples over one nominal period. These are local engineering targets. The first implementation allocated a new reply buffer per frame and exceeded the CPU target. The parent now reuses a bounded buffer.

Each run uses one outstanding message, 20 warm-up frames and 360 timed frames. One frame in ten covers 180×56 cells and the others cover one row. The timing includes pipe transfer, envelope processing, return to the parent, comparison and structured decode. There is no compositor, input device or graphics renderer in this test.

The table reports medians from the f6b7e4c prototype, before the launch-time close-on-exec change, with four runs per configuration on one Linux laptop on battery, with hardened_malloc and both modes interleaved. CPU includes parent and child user and system time over the full run including startup and warm-up. Peak RSS sums simultaneous samples from procfs every 50 ms, so shared pages may count twice and short peaks may be missed.

| Messages/s requested | Reader | p50 ms | p95 ms | p99 ms | CPU ms | Peak RSS MiB |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 60 | Thread | 0.165 | 1.640 | 1.988 | 136 | 15.1 |
| 60 | Process | 0.229 | 2.185 | 2.447 | 202 | 28.3 |
| 120 | Thread | 0.182 | 1.839 | 2.142 | 151 | 14.8 |
| 120 | Process | 0.202 | 2.118 | 2.403 | 191 | 28.8 |

All 5,760 timed messages finished within one nominal period. An idle helper accumulated no scheduled CPU time or context switches over a separate 30-second sample. Hardware wakeups, energy and actual presentation remain unmeasured.

**Decision.** Keep this experiment out of the desktop path. The earlier series with buffer reuse cost 23% more CPU at 60 and 19% more at 120. A repeat with startup descriptor checks in place cost 48% and 27% more respectively, exceeding the provisional 25% threshold. Thread results varied substantially between runs. Measure transfer cost and repeat under controlled power conditions before extending the protocol.

### Four-byte replies

The revised helper uses a fixed input buffer. It checks that the decoded frame matches the end of the received message before returning the frame length alone. The parent retains its input until the reply arrives. The example supports only one request in flight. The new framing and the smaller reply changed together, so their individual contributions are unknown.

A second interleaved comparison used four runs of each variant at each rate on battery. The full-reply binary came from 023ed28. The other columns use the same timing and memory conventions as above.

| Messages/s | Reader | p50 ms | p95 ms | p99 ms | CPU ms | Peak RSS MiB |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 60 | Thread | 0.206 | 1.877 | 2.198 | 154 | 15.1 |
| 60 | Process, full reply | 0.211 | 2.124 | 2.511 | 207 | 28.7 |
| 60 | Process, length only | 0.220 | 1.616 | 1.840 | 185 | 28.8 |
| 120 | Thread | 0.178 | 1.953 | 2.218 | 162 | 15.2 |
| 120 | Process, full reply | 0.214 | 2.188 | 2.557 | 203 | 28.4 |
| 120 | Process, length only | 0.196 | 1.559 | 1.778 | 176 | 28.8 |

The revised process used 20.1% more CPU time than the thread at 60 and 8.5% more at 120. It passed the preliminary limits in this series. The median message still took longer than on the thread. A production decision also depends on live socket reads, rendering, input latency, backpressure and memory across multiple windows.

### Wayland presentation feedback

The [optional probe](zellij-utils/examples/reader_lab/README.md#optional-wayland-timing-probe) commits a translucent 1×1 surface after each validated reply. Both processes use CLOCK_MONOTONIC. The start timestamp precedes the request write. The end timestamp comes from the compositor’s wp_presentation feedback. This path includes the marker pipe and the separate Wayland client. It excludes text rendering, keyboard input and Zellij’s window event loop.

The display stayed at 120 Hz for all trials. The request rate used absolute deadlines. Two series each alternated four runs per configuration with 20 warm-up and 360 measured updates per run. The table pools both series. Intervals use adjacent presented updates within the same run. Latency percentiles exclude discarded updates.

| Requests/s | Reader | Presented / sent | Interval p50 / p99 ms | Start to presentation p50 / p99 ms |
| ---: | --- | ---: | ---: | ---: |
| 60 | Thread | 2616 / 2880 | 16.666 / 25.002 | 9.809 / 15.197 |
| 60 | Process | 2880 / 2880 | 16.666 / 25.002 | 9.004 / 17.424 |
| 120 | Thread | 2825 / 2880 | 8.333 / 16.666 | 11.173 / 17.263 |
| 120 | Process | 2880 / 2880 | 8.333 / 8.337 | 14.832 / 16.451 |

One 60/s thread run accounted for all 264 discards in that row. It included an 8.09 s presentation gap while the time from request to commit remained below 3.1 ms. The cause is unknown. The repeat showed no such gap. At 120/s both modes sustained a median interval of one refresh. The runs were not phase-locked to scanout, so latency differences cannot be attributed solely to the reader. These measurements do not establish an improvement to the live terminal. The experiment remains opt-in.

## Promotion checklist

Use disposable sessions, synthetic data and temporary credentials. Never publish terminal recordings, real commands, private keys or raw environment dumps.

1. Link the commit and CI run. Record the exact tests and any skipped checks. Separate failures from missing infrastructure.
2. Check two windows, tabs, pane resizing, clipboard, recording, session restoration, working directory and exit status. Verify Kitty placement deletion and output changes between monitors.
3. Check SSH, SFTP, Git signing, cold rootless Podman startup and a disposable container. Verify the shell's original privilege settings. Test run0 interactively on an appropriate host without capturing credentials.
4. Compare against the previous reviewed build. Keep installation manual until provenance and rollback checks pass. If a check fails, preserve the last working version.
5. Update the status table and [fork notes](FORK.md) with the evidence, residual risk and any upstream replacement. Mark an item complete only when its acceptance checks pass.
