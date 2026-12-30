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
| [R5](#r5) | SELinux pilot for the optional indicator | AC-6, CM-7 | Enforcing VM pilot and physical resume tested |
| [R6](#r6) | Separate IPC parser process | SC-39, SC-3 | Desktop performance bounds met, idle wakeup attribution open |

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
- [x] Exercise the combined behavior in two disposable sessions with a slow consumer. Measure peak resident memory, responsiveness and cleanup separately from the byte counters.
- [x] Document socket ownership and current routing. Require matching Linux peer credentials, keep watcher routing read-only during registration and test ordinary CLI attribution.
- [x] Limit the minute widget to clock operations and bounded power updates. Test existing grants and ordinary plugin behavior separately.
- [x] Compare SELinux contexts on Linux session and desktop sockets, including the asynchronous shutdown client. Test matching sockets and synthetic domain and category mismatches.
- [x] Evaluate narrower per-operation rights for same-user clients while preserving CLI automation, session discovery, pane mirrors and the optional widget.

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

### Per-operation authority: host replies

The existing session state records the client selected for each forwarded host
query. A reply is now accepted only from that client and consumes the pending
token once. Replies from another attached client, unknown tokens and duplicate
replies are discarded before screen dispatch. Disconnect cleanup still releases
the owning client's outstanding forwards. This is connection-scoped authority,
not authentication of the executable or general containment of the same UID.
CLI actions, discovery, pane mirrors and the widget interface are unchanged.
The router also distinguishes a connection that starts with an interactive
handshake and whose participant request is dispatched. Six host-terminal
notifications are refused on other openings: desktop notification replies,
theme and focus, nested frames, keyboard visibility and mobile preferences.
A rejected web attachment does not gain these rights. The watcher allowlist,
pre-registration discovery and mirror handlers and independent forwarded-reply
token check remain in place. This separates connection roles, not processes
or identities: a same-UID peer can still request an interactive attachment.

The nine focused server regression checks passed: token ownership, duplicate and
foreign replies, disconnect cleanup, the new role gate, watcher registration,
CLI attribution and two independent slow-queue tests. The Unix-socket watcher
test was blocked by the build sandbox (EPERM) but passed on the target laptop
using the same test executable. Seven additional watcher, CLI and widget tests
and all 82 pane mirror tests passed on that laptop.

### Combined desktop slow-consumer measurement

On the target Fedora/Sway Linux x86-64 laptop, the opt-in
`.github/scripts/test-slow-consumer.py` opened two disposable real POSIX shell
windows with separate private session sockets. It stopped only one window for
approximately five seconds while submitting a synthetic producer at 60 and
120 requests/s. The independent shell processed ten synthetic CLI probes
during each pause, the producer completed, the paused client resumed, and the
surviving shell worked after the other server was killed. A third candidate run
also verified both names were discoverable by the CLI and all test-created
server processes and sockets were removed.

| Binary / requested cadence | Healthy before p50 | Healthy during p50/p95 | Peak combined RSS | Other session cleanup and survivor |
| --- | ---: | ---: | ---: | ---: |
| Installed 0.46.2, 60/s | 95.9 ms | 171.0 / 227.2 ms | 476,644 KiB | 306.4 ms |
| Installed 0.46.2, 120/s | 96.0 ms | 184.2 / 213.2 ms | 468,108 KiB | 392.7 ms |
| R4 candidate test profile, 60/s | 349.8 ms | 354.8 / 368.0 ms | 582,964 KiB | 605.3 ms |
| R4 candidate test profile, 120/s | 347.1 ms | 352.7 / 360.1 ms | 579,804 KiB | 584.8 ms |

Candidate SHA-256 (stripped executable):
`4d77a7a77a4274aa5e55c15aac48bd1896c3f4816fd2bfc408f827f548c01be4`.
The original installed executable's source provenance and build profile were
not matched; the candidate is an unoptimized test-profile build transferred
from the build environment. This is a functional isolation test, not a
performance comparison. The latency includes two CLI launches, the RSS sum may
count shared pages twice, the requested producer cadence is not a GUI frame
rate, and the synthetic workload does not establish saturation of the queue
byte budget. The candidate check verified process as well as socket cleanup;
the installed baseline checked socket cleanup only.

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
- [x] Test startup, suspend, resume, updates and removal. Review denials individually. Keep the login mapping unchanged. Drop the proposal if it requires recurring manual policy edits or adds no measurable restriction.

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

### Disposable enforcing VM policy pilot (2026-12-30)

A new Fedora Cloud 45 x86-64 KVM guest used a freshly generated disposable
login key and a private overlay of the official SHA-256 and OpenPGP-verified
[Fedora Cloud image](https://fedoraproject.org/cloud/download/). Neither the
host SELinux policy, its login mapping, nor existing guests were modified.
The [synthetic fixture](.github/scripts/r5-pilot/) retained the actual
systemd service hardening, published only synthetic status and refresh files,
and attempted explicit nonsecret access probes.

The same-UID direct run could read the two synthetic home markers and connect
to a synthetic socket. Under the existing systemd restrictions both home
markers and the socket were hidden (ENOENT). A world-readable synthetic file
labeled var_lib_t remained readable. The dedicated domain preserved the
cache writes and reload, hid the two home markers, and refused the synthetic
socket and var-lib file (EACCES). Its effective policy had no allow rule for
var_lib_t file read, nor user_tmp_t sock_file write or unconfined_t socket
connectto; socket creation and the dedicated cache write were allowed.
AVC collection returned no matching records, even with dontaudit temporarily
disabled and a scoped syscall audit rule. The observed access results and
loaded policy were checked individually; no denied probe was granted.

The executable transitioned to r5_cache_pilot_t under the existing
NoNewPrivileges and namespace settings. A replacement executable received
its persistent custom label via restorecon and restarted in the same domain;
new cache files retained their custom type. An initial fixture stop timed
out because it was PID 1 in PrivatePIDs; adding an explicit SIGTERM handler
fixed the synthetic fixture without weakening the service. Clean removal
stopped it with Result=success and MainPID=0, restored ordinary labels,
removed the module, and confirmed the login mapping was unchanged.

The guest actually entered ACPI S3 (QMP suspended, kernel PM suspend entry
deep) and resumed (QMP system_wakeup, kernel S3 wake and suspend exit).
The guest logind monitor received PrepareForSleep(false) and requested
nonblocking reload. The fresh synthetic sample appeared about 89.7 ms
after the monitor timestamp (CLOCK_BOOTTIME). The guest remained enforcing,
and the test module was removed before the guest was shut down.

**Decision:** retain the synthetic policy pilot as evidence, not as a
deployable policy. The extra file read restriction is measurable and no
policy edit was needed for an executable update, but the actual external
collector's UPower/udev, hardware sensors, and packaging/label installation
still need separate evaluation before deployment. This guest test is not a
real laptop suspend, physical wakeup measurement, or first rendered widget
frame. That checklist item stays open.

### Physical laptop suspend and resume

The [read-only physical-resume observer](.github/scripts/r5-pilot/r5-physical-resume.py)
copied only the deployed collector's status and refresh marker into an isolated
headless widget fixture. The real collector cache was never modified by the
observer, and the fixture had a distinct synthetic stale value. A user-approved
real laptop s2idle cycle was confirmed by the kernel journal and a 2.501 s
CLOCK_BOOTTIME versus CLOCK_MONOTONIC jump. The first fresh recorded frame
appeared within 6.964 s of the observed logind resume, 29.117 ms after mirroring
the cache. The existing main swayidle process predated the configured reload
hook, and the service reload timestamp did not change; this is **not** evidence
that the configured hook ran.

A second user-approved cycle used a temporary swayidle instance containing
only the exact configured after-resume command. The primary idle manager was
left untouched. The kernel confirmed s2idle and the observed clock jump was
10.285 s. The temporary swayidle journal showed the logind resume signal,
then command launch 21.9 ms later. The service's ExecReload timestamp advanced,
its process returned 0, the collector PID remained 423115, and the refreshed
marker was observed 276.761 ms after the observer's logind resume signal. The
stale widget was verified, but a matching fresh frame was not observed within
the subsequent 10 s recorder window; the direct hook-to-frame acceptance
criterion remains open. The temporary hook, recorder and scratch cache were
removed after the test. The original idle manager and collector remained active.

The kernel's system-wide power wakeup counter increased by 166 and 345 during
the two observation windows; CPU idle-state entry counters increased by 607,885
and 440,915 respectively. The windows span awake work and suspend, have
different lengths, and include other user processes. These are hardware/system
counter observations, not widget-attributed wakeups; neither compares idle
energy with and without the widget. The item remains open for a controlled,
attributed wakeup comparison and the direct hook-to-fresh-frame measurement.

## R6

**Evaluate isolating the parser address space.** SSDF PW.1 and PW.2. Compare a prototype with the existing reader on identical hardware and workloads.

- [x] Specify the synthetic helper’s descriptors, privileges and reply format. Validate its output in the parent. Check that an independent helper continues after the first exits abnormally.
- [x] Design the production broker and test window and shell continuity with disposable sessions.
- [x] Measure the isolated transfer path and compositor feedback for a one-pixel test surface on a 120 Hz display.
- [x] Compare release builds at physical 60 and 120 Hz with actual presentation feedback, CPU, peak RSS, synthetic key-to-presentation latency and large Kitty placements. See [physical measurements](#physical-display-comparison-2026-12-30).
- [ ] Attribute idle hardware wakeups to the tested processes under comparable conditions.
- [x] Set preliminary limits from repeated synthetic runs and keep the prototype off the default path.
- [x] Check the desktop workload against the [performance limits](#fixed-candidate-repeat-and-failure-isolation) on the physical panel at both refresh rates.

For R6, input timing starts at `App::press` and ends when Wayland confirms presentation of the matching PTY response. This includes the IPC path under comparison. Optical key-to-pixel timing is optional for diagnosing the full device path. No video is required for promotion. The broker stays opt-in pending wakeup attribution and the [promotion checklist](#promotion-checklist).

### Render envelope experiment

The [reader example](zellij-utils/examples/reader_lab/) compares the existing reader with a separate process using the same protobuf conversion and Linux x86-64 seccomp code. It accepts synthetic render messages through a one-way pipe. A child process receives no session, Wayland or recording descriptor. The original process prototype returned length-prefixed frame bytes. The current version returns a checked length. The parent validates the corresponding suffix of its own message against a known fixture and decodes the structured frame. CI checks the helper configuration, reply bounds and independent progress after terminating one of two helpers. The production terminal continues using the restricted thread.

In the desktop client, the sender and receiver share a duplex session connection. Passing a duplicate to the child would also give it a path to send commands. A future design must keep peer checks, session ownership, clipboard policy, host replies, recording, window routing and frame acknowledgments in the parent. The parent must validate replies without a fixture, handle timeouts and terminate only the affected connection on failure. Resuming parsing midstream after a failed helper could lose prefetched bytes.

### Native render-only test fixture

The [opt-in GUI fixture](zellij-utils/examples/reader_lab/README.md#opt-in-graphical-integration-fixture-r6)
exercises a disposable pair of native Zellij windows through the existing
filtered client loop. Its coordinator feeds each helper bounded canonical
render-only messages and independently checks the exact envelope, reply length,
and structured frame. It uses a monotonic three-second deadline for both pipe
directions, keeps all session, window and input authority outside the child,
and discards a failed helper without retrying its request. It tests a paused
helper and a separate killed helper, frame acknowledgments, successful graphics
buffer swaps and synthetic keyboard dispatch in the surviving window.

This fixture uses simulated connections. The live trials below cover socket
framing and disposable shells. The fixed candidate completed twelve headless
runs with feedback for all 1,277 swaps. The physical release measurements follow below.

### Candidate receive-side broker

The candidate `ipc::isolated_reader::IsolatedReader` consumes the **original**
buffered read stream by ownership. The experimental
`IpcReceiverWithContext<ServerToClientMsg>::into_isolated_reader` handoff
moves the same `BufReader`, so bytes prefetched during the ordinary handshake
are not lost or read from a cloned transport. It retains the shared encoded-byte
receive lease until the parent callback returns, including during the helper
exchange. The helper receives only the body of an exact canonical render
envelope; it cannot select a destination, acknowledge a frame or send commands.
The parent rejects repeated/unknown outer fields, noncanonical lengths, oversized
or invalid frames and incorrect replies, without trying another decoder for a
malformed envelope. Existing known control variants still use the ordinary
protobuf converter in the parent. This limits the experiment to render messages,
not the complete IPC parser.

On any failure the candidate permanently poisons that stream. The coordinator
drops the owned read stream and must close the remaining sender/connection
and reap its helper rather than recover or forward prefetched bytes. Other windows use separate streams and helpers;
the sender and session ownership remain in the parent. The mixed-stream check
uses the real serialized server contract, alternates control and render
messages, then kills one helper with control bytes already buffered.
The graphical fixture uses the same candidate route for each complete synthetic
packet and the separate deadline-bound process exchange. It verifies
that the affected stream cannot continue and that the healthy stream can.

For live integration, construct the helper before applying the existing reader
thread filter; retain the sole buffered reader and existing peer verification,
keep the parent control path and sender unchanged, and use the deadline-bound
pipe exchange from the graphical fixture (not the blocking lab check). The
helper lifecycle belongs to an unrestricted coordinator: the existing filtered
reader cannot signal or reap a process and must not gain those privileges.
The candidate's shared 4 MiB render cap (previously 256 KiB) and strict outer
encoding are intentionally narrower than the current 256 MiB framing limit;
real graphics and recorded workloads must establish a compatible bound before
enabling this path. A single
ordered stream cannot deliver controls queued behind a stalled frame without
changing the protocol. The shared lease counts encoded buffers, not decoded
values, socket queues or helper RSS.

### Opt-in live broker verification (2026-12-30)

The experimental Linux x86-64 native integration requires both a build
with `--features experimental-reader-broker` and the explicit local
environment variable `ZELLIJ_EXPERIMENTAL_READER_LAB` pointing to an absolute
reviewed, built helper. The default executable feature set and runtime reader
remain unchanged. Remote session messages do not activate or select a helper.

Each local connection starts a separate unrestricted owner/coordinator thread
before the filtered client loop is started. The helper is launched with no
environment, three standard descriptors only, no-new-privileges and a
parent-death signal tied to its owning coordinator lifetime. It retains its
own parser seccomp policy. The filtered socket reader transfers only a bounded
render-envelope copy through a one-job channel, retaining the shared receive
lease through the response. The coordinator uses the existing absolute
three-second bidirectional pipe deadline and is solely responsible for signal
and reap. A failure closes the queue and permanently poisons the receive path;
there is no fallback or midstream recovery. Server commands, acknowledgments
and the actual session socket stay in the existing parent.

The stripped experimental executable SHA-256 was
`9a1032ea99370d0c4ba5f2507f50412c41619df04e61fb5ae9e716ce4e6fa262`
and helper SHA-256 was
`d838b5621507977a79d2f0ead3d6a0d47ee17c1a7de6bf797836beb0e7055130`.
The mixed-stream helper check and three focused terminal fixture tests passed.
The opt-in `.github/scripts/test-live-reader-broker.py` opened two real
independent Wayland windows with actual POSIX shells and private session
sockets. One trial stopped the exact owned helper; another killed it.
The failed helper disappeared about 3.20 s and 0.69 s respectively, measured
from failure injection through the independent CLI probes and cleanup check.
Both shells remained responsive, the unaffected client received 18 structured
render messages versus 9 before the failure in each run, no replacement helper
was created for the failed connection, and both test sessions and helpers
were cleaned up. The recording was synthetic and temporary.

These checks distinguish real socket and shell continuity from the earlier
simulated fixture. They do not prove compatibility with oversized graphics,
remote transports, or a full release build. The rendered frame records
measure reception, not presentation. Actual desktop presentation and the
performance/promotion checks remain separate.

### Target laptop verification (2026-12-30)

The exact R6 v2 patch was applied to `c7a9f8f`. On Linux x86-64, the helper
and terminal test harness were built with Rust 1.95.0, transferred to the
target Fedora/Secureblue laptop, and verified by SHA-256 before execution.
The native display was the active Sway Wayland session (not a headless
compositor). No changes were made to the installed terminal or main checkout.

| Test on the target laptop | Result |
| --- | --- |
| `reader_lab check` (mixed framed stream and helper isolation) | Passed |
| `window::isolated_reader_tests` headless tests | 3/3 passed |
| `isolated_render_frames_reach_windows_and_survive_a_peer_failure` | 1/1 passed (0.26 s) |

The two-window fixture reached successful graphics buffer swaps, validated the
expected glyphs and ACKs, intentionally terminated one helper, and verified
continued rendering, ACK and synthetic keyboard dispatch in the survivor.
The expected lost-connection notice appeared for the failed worker. The
transferred executables reported a libcurl symbol-version warning, but all
the above tests completed; this is not a native Fedora build compatibility
or networking test.

Separately, the currently installed baseline terminal (version 0.46.2)
opened two disposable real shell sessions on Wayland, both accepted
addressed input, and the second remained usable after terminating the first.
This baseline check predates the live broker trials. See the physical display comparison for candidate measurements.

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

### Actual native-window presentation (partial)

On the Fedora/Sway laptop, the same experimental-build binary (SHA-256 `3e87abdc8384033a52d6ffb2281ca27b56a27ff6c621d505385cc9bbe64af9b3`) ran with baseline versus opt-in broker. The new [measurement script](.github/scripts/measure-live-reader-broker.py) queries the actual EGL surface using `wp_presentation`, not a marker surface. All completed windows reported 1000×600 pixels, visible and focused, and 8,333,263 ns compositor refresh. Producers issued synthetic PTY updates at 60/120 per second, not a physical refresh-rate change. CPU and total peak RSS sum the GUI, server and helper if applicable. These are development-build samples, not release measurements.

| Sample | Rate | Reader | Presented / requested swaps | Presentation intervals p50/p95/p99 ms | CLI→shell p50/p95/p99 ms | Active CPU ms | Peak RSS MiB | Idle CPU ms / voluntary switches |
| --- | ---: | --- | ---: | --- | --- | ---: | ---: | --- |
| Pilot (2 s) | 60 | baseline | 120/120 | 16.666/25.0/25.002 | 394.672/751.679/751.679 | 1070.0 | 270.9 | 10.0 / 56 |
| Pilot (2 s) | 60 | broker | 120/120 | 16.666/16.676/16.682 | 349.388/735.104/735.104 | 1200.0 | 289.9 | 10.0 / 54 |
| Trial 1 (3 s) | 60 | baseline | 180/180 | 16.666/16.682/25.002 | 394.32/742.678/742.678 | 1650.0 | 276.8 | 30.0 / 77 |
| Trial 1 (3 s) | 60 | broker | 180/180 | 16.666/16.68/25.009 | 394.81/738.103/738.103 | 1760.0 | 295.1 | 20.0 / 75 |
| Trial 1 (3 s) | 120 | baseline | 275/275 | 8.334/16.668/16.67 | 395.237/680.493/680.493 | 2940.0 | 274.5 | 10.0 / 69 |
| Trial 1 (3 s) | 120 | broker | 279/279 | 8.334/16.668/16.669 | 388.408/621.639/621.639 | 2870.0 | 294.1 | 30.0 / 70 |

All completed windows received feedback for every requested swap; the 120/s runs coalesced some producer updates (360 each). The broker increased measured peak RSS. Two attempts also lost the helper during warmup; the repeated production comparison stopped rather than silently omitting those failures. The workload and partial result therefore do not support promotion. Idle context switches are a scheduling proxy, not hardware wakeups; CLI-to-shell uses separate CLI process invocations, not keyboard-to-photon timing. The following sections cover the startup fix and the repeated release comparison.

### Headless reproduction of the startup regression

A separate Sway compositor, launched with the headless backend (no physical
output or desktop change), completed two baseline/broker pairs at a small
1000×600 output with 212/212 swaps presented per mode. At a 2560×1600
headless output with the test window resized to 1000×600, two pairs passed,
but the third broker launch lost its helper during warmup; the matching
baseline remained healthy. The failure is therefore reproducible without the
user's real desktop or fullscreen state. This is a startup reliability
regression, not evidence that the broker's transfer latency is worse. The
root cause remains unconfirmed; preserve fail-closed behavior and do not
promote the experiment.

### Startup frame-size regression

An instrumented build reproduced the startup failure on the independent
2560×1600 headless Sway output. Its fixed-class diagnostic was
`R6_READER_FAILURE RenderSize`, before a render frame was applied. The
previous 256 KiB render cap is below the size of an ordinary complete
320×100-cell frame (~640 KiB), so racing the resize could disconnect the
opt-in reader. The baseline does not use this experiment's narrower cap.

The candidate now shares one explicit 4 MiB render limit between the parent
route, deadline-bound broker and helper, with at most 16 bytes of envelope
overhead. This is a finite compatibility adjustment, not the general
256 MiB framing limit. Existing framing leases, exact-envelope validation,
reply-length checking, structured-frame decoding, single in-flight request
and fail-closed teardown remain unchanged. The diagnostic is opt-in and
reports only a fixed rejection class; it never includes terminal content.
A large complete cell-frame regression and the over-limit rejection tests
cover the boundary. The 256 KiB measurements describe the earlier build. The following
comparison uses the corrected limit.

### Fixed-candidate repeat and failure isolation

The shared-cap build (terminal SHA-256 `2361410caaf6bb74d01477d24ec3336bf1db8f58ca90a361761d84d4cb66be86`, matching helper `73532fab3617508d00842a8a77290632366e3a1b8c64da0f0d814e99ee887ab2`) compiled successfully. All nine isolated-reader unit tests passed, including a complete 320×100 cell frame exceeding 256 KiB and rejection of frames above the new bound. The helper mixed-stream and isolation/protocol checks passed in the build environment and on the laptop. Both failure injection trials after the fix preserved the other window and both real disposable shells; cleanup took 3,186 ms for a paused helper and 705 ms for a killed helper.

The 2560×1600 headless Sway output with 1000×600 test windows completed all twelve interleaved runs (three per mode at each 60/120 update rate), including six broker startups. All requested swaps received feedback. No reader rejection occurred. The compositor was virtual and its reported refresh period was zero; these data are not physical scanout or keyboard-to-photon timing.

| Updates/s | Reader | Frame arrival p50/p95/p99 ms | Virtual presentation interval p50/p95/p99 ms | CLI→shell p50/p95/p99 ms | Active CPU median ms | Peak RSS MiB | Idle CPU ms / voluntary switches | Presented / swaps |
| ---: | --- | --- | --- | --- | ---: | ---: | --- | ---: |
| 60 | baseline | 16.686/18.165/18.737 | 19.026/19.84/20.125 | 349.698/718.583/718.583 | 1000.0 | 278.7 | 10.0 / 52 | 316/316 |
| 60 | broker | 16.696/17.856/18.269 | 18.744/19.548/19.871 | 348.567/573.076/573.076 | 960.0 | 299.8 | 10.0 / 51 | 320/320 |
| 120 | baseline | 8.366/9.725/10.295 | 18.911/19.525/19.794 | 349.979/695.539/695.539 | 1480.0 | 274.5 | 10.0 / 51 | 318/318 |
| 120 | broker | 8.35/9.45/10.057 | 18.611/19.37/19.625 | 348.494/643.232/643.232 | 1350.0 | 297.5 | 10.0 / 49 | 323/323 |

The corrected broker used approximately 21–23 MiB more aggregate peak RSS in this series; the measured CPU medians and frame-arrival tail were not worse. This comparison supports the startup fix, not a change to the default reader. The physical release comparison below follows up on these virtual measurements. For this workload we require zero unexpected disconnects or unaccounted swaps, at most one physical refresh interval of regression in presentation latency tails, at most 25% CPU overhead and at most 32 MiB additional aggregate peak RSS per window. The next section evaluates these bounds on the physical panel.

### Physical display comparison (2026-12-30)

The [1060009 release build](https://github.com/Dantiox/zellij/commit/106000972fc61cd40934c8706850ff895452ac06) used the fork's release profile with the additional experimental feature. Both modes ran the same executable (SHA-256 `e89f618f8f526e8c365aaae1670fcfbc2cebdd6df079dea744b530f1106c7bad`). Only the broker received the helper path (helper SHA-256 `e67aa9ac8999409c71ef991db2f89a8b0bb540e8c7e35aa01f6f756d26fb52a9`). CI packages neither the experimental feature nor the helper.

On the built-in 2560×1600 panel under Sway, the physical modes were 60.001 and 120.001 Hz. Wayland feedback reported 16,666,388 and 8,333,263 ns respectively. The [measurement script](.github/scripts/measure-live-reader-broker.py) accepts `--system-idle`. Select the corresponding physical mode separately before each `--hz 60` or `--hz 120` run. Use a visible test workspace, `--position-test-window --repeats 3 --seconds 4 --idle 8` and the release executable and helper. The producer updated 78×24 text cells inside a 1000×600 window. The order was baseline/broker, broker/baseline, baseline/broker. An initial series had a first-run Welcome overlay intercepting keys. The results below exclude it. One further sample lost visibility and the affected pair was repeated. No unexpected disconnect occurred in the retained series.

Times are pooled p50/p95/p99 in ms. CPU is median aggregate process time over the producer invocation and drain. Peak RSS sums process RSS and can double count shared pages. Acknowledged swaps count actual presentation feedback. Multiple producer writes can share one swap.

| Hz | Reader | Frame arrival | Presentation interval | Swap to presentation | Applied to presentation | CPU ms | Peak MiB | Presented / swaps |
| ---: | --- | --- | --- | --- | --- | ---: | ---: | ---: |
| 60 | baseline | 16.657/17.496/18.080 | 16.666/33.332/33.335 | 22.686/31.586/33.523 | 27.624/44.404/44.606 | 980 | 228.0 | 657/657 |
| 60 | broker | 16.667/17.485/18.046 | 16.666/33.331/33.336 | 23.344/32.479/33.923 | 31.656/43.600/48.717 | 1000 | 245.8 | 660/660 |
| 120 | baseline | 8.326/9.446/9.945 | 8.333/16.667/16.668 | 8.327/14.683/16.448 | 11.873/20.973/21.401 | 1820 | 230.0 | 1201/1201 |
| 120 | broker | 8.339/9.359/9.901 | 8.333/16.667/16.668 | 7.903/14.199/16.259 | 15.096/18.270/23.741 | 1760 | 241.4 | 1215/1215 |

All 3,733 swaps were presented. The 120 Hz runs presented about 100–101 swaps/s for 120 requested updates/s. At both frequencies the p95 interval was two refresh periods. The broker added 4.111 ms at 60 Hz and 2.340 ms at 120 Hz to the p99 applied-to-presentation time. CPU changed by +2.0% and −3.3%, peak RSS by +17.8 and +11.4 MiB. These observations meet the bounds for this workload. Three pairs do not establish a general CPU improvement.

**Input and graphics.** A separate instrumented release fixture used 2048×1350 windows. A numbered marker triggered a synthetic `App::press` in the test window. A raw PTY read the key and returned a different numbered marker. Its exact frame sequence was matched to Wayland presentation. Each row covers 100 matches out of 100. This includes server routing, PTY response and rendering. It excludes the switch, physical keyboard, compositor input delivery and panel response.

| Hz | Baseline p50/p95/p99 ms | Broker p50/p95/p99 ms |
| ---: | --- | --- |
| 60 | 34.397/48.762/51.601 | 35.569/51.175/52.304 |
| 120 | 19.130/25.313/27.980 | 18.857/26.152/27.934 |

All 24 Kitty placements (alternating 1024×768 and 1920×1080 RGB sources, 220×60 cells) had matching presented frames. The decoded placement used 8,448,000 bytes. The largest observed structured frame was 499,938 bytes. This exercises the corrected startup limit and local large-image path. It does not establish support for arbitrary inline graphics above the 4 MiB limit.

**Idle and remaining evidence.** Across six eight-second broker samples the helper and client had zero recorded voluntary or involuntary context switches. The baseline client also recorded zero. Median aggregate idle CPU was 30 ms in both modes at 60 Hz and 20 ms at 120 Hz. Median system-wide C1–C3 entries/s were 4,462 vs 4,632 at 60 Hz and 4,340 vs 4,654 at 120 Hz. Background activity varied considerably, including one sample at 11,641 entries/s. The counters cover all 16 logical CPUs. They cannot establish a battery penalty or attribute hardware wakeups to the application. The privileged trace did not start. Kernel confidentiality lockdown remained enabled. Direct hardware wakeup attribution remains open. Keep the broker opt-in.

## Promotion checklist

Use disposable sessions, synthetic data and temporary credentials. Never publish terminal recordings, real commands, private keys or raw environment dumps.

1. Link the commit and CI run. Record the exact tests and any skipped checks. Separate failures from missing infrastructure.
2. Check two windows, tabs, pane resizing, clipboard, recording, session restoration, working directory and exit status. Verify Kitty placement deletion and output changes between monitors.
3. Check SSH, SFTP, Git signing, cold rootless Podman startup and a disposable container. Verify the shell's original privilege settings. Test run0 interactively on an appropriate host without capturing credentials.
4. Compare against the previous reviewed build. Keep installation manual until provenance and rollback checks pass. If a check fails, preserve the last working version.
5. Update the status table and [fork notes](FORK.md) with the evidence, residual risk and any upstream replacement. Mark an item complete only when its acceptance checks pass.

### Disposable shell promotion evidence (partial)

The [promotion shell fixture](.github/scripts/test-promotion-shell.py) used an
isolated Sway headless compositor and fresh shell, keys, Git repository and
Podman storage on the laptop. Both the opt-in broker and the same binary without
the broker passed loopback OpenSSH public-key authentication, host key
verification, a byte-for-byte SFTP download, synthetic ED25519 Git SSH signing
and signature verification, and rootless Podman cold `info` (reported true).
Both shells had the host UID (1000), zero effective capabilities and unchanged
NoNewPrivs (0). The `run0 --version` check passed, but interactive elevation
was not attempted.

Both modes returned 139 when running a disposable Podman rootfs. A tiny static
marker also returned 139 under Podman directly outside Zellij, although it
executed successfully on the host. The issue therefore reproduces independently
of the terminal; no host security settings were changed. Actual container
execution and interactive run0 remain blocked promotion checks.
