# Disposable SELinux pilot (R5)

**Run only in a new disposable Fedora enforcing VM named `dot-r5-disposable`.**
This is a synthetic fixture, not the real indicator or a production policy.
The login mapping and enforcing mode must stay unchanged. Never install this
module on the actual desktop or apply a blanket audit2allow result.

In the guest, build `r5-cache-pilot.c` with GCC. Use an unconfined
`dotpilot` account with a writable home and a local user systemd instance.
Create the exact synthetic marker files at `~/r5-outside-marker`,
`~/.ssh/r5-synthetic-marker`, and `/var/lib/r5-pilot/public-marker`;
a disposable AF_UNIX listener can use `/run/user/$UID/r5-synthetic.sock`.
Do not use actual SSH keys, session sockets, or private files. Create
`~/.cache/zellij-power-pilot`, then install the test executable to
`~/.local/bin/r5-cache-pilot` and the test service to
`~/.config/systemd/user/r5-cache-pilot.service`. Start and reload the unit
with the ordinary systemd restrictions first. Check the synthetic `probe`,
`status`, and `refresh` files in the cache.

Build the review-only test policy in the guest with
`make -f /usr/share/selinux/devel/Makefile r5_cache_pilot.pp` and install
the module with `semodule -i`. Label exactly the executable with
`r5_cache_pilot_exec_t` and the cache tree with `r5_cache_pilot_cache_t`
using persistent `semanage fcontext` entries and `restorecon`. Check the
running process label, reload, and compare the probe results to the baseline.
Keep NoNewPrivileges, the existing service namespace hardening, and all
login mappings intact. Do not grant the denied marker or socket operations.

The test fixture handles SIGTERM explicitly because a service with
PrivatePIDs runs as PID 1 in its private PID namespace. On update, use the
persistent fcontext rule to restore the executable label before restarting;
cache files created inside the labeled directory inherit its cache type.

The optional `r5-resume-monitor.py` observes guest logind PrepareForSleep
and issues the same nonblocking user-systemd reload pattern as the existing
desktop resume hook. It does not imitate hardware power data. Start it as a
disposable guest user service, initiate suspend inside the guest, and use
`r5-qmp-wakeup.py` on the host only from the directory of the private
QMP socket of the named guest. It verifies the QEMU guest name and a genuine
QMP suspended state before requesting wake. Check the guest kernel sleep
records and the timestamp in the synthetic cache.

Stop the test unit and monitor, remove the two fcontext entries, restore
the ordinary labels, remove the test module, compare the login mapping, and
verify enforcing remains active. Remove the synthetic units/executable and
shut down the guest. The experiment is not a hardware wakeup measurement and
does not exercise the real collector's UPower/udev or sensor permissions.
