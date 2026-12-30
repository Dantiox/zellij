#!/usr/bin/env python3
"""Opt-in R6: two real disposable native windows and two disposable shells.

Uses the explicitly compiled experimental path, visible Wayland windows and
synthetic recordings. The recorded frame stream is not compositor presentation.
Only the precise helper spawned under the test window is stopped or killed.
"""
import argparse
import json
import os
from pathlib import Path
import runpy
import shlex
import signal
import subprocess
import tempfile
import time

util = runpy.run_path(str(Path(__file__).with_name('test-slow-consumer.py')))
wait_for, socket_pids = util['wait_for'], util['socket_pids']


def helper_children(pid, lab):
    pids = set()
    for path in Path(f'/proc/{pid}/task').glob('*/children'):
        try:
            pids.update(int(n) for n in path.read_text().split())
        except FileNotFoundError:
            pass
    exact = []
    for child in pids:
        try:
            if Path(f'/proc/{child}/exe').resolve(strict=True) == lab:
                exact.append(child)
        except (FileNotFoundError, PermissionError):
            pass
    return exact


def frames(path):
    count = 0
    try:
        with path.open() as records:
            for line in records:
                if not line.endswith('\n'):
                    continue  # the writer is still running
                record = json.loads(line)
                if 'RenderFrame' in record.get('msg', {}):
                    count += 1
    except FileNotFoundError:
        pass
    return count


def run(binary, lab, display, failure):
    with tempfile.TemporaryDirectory(prefix='zr6-') as tmp:
        root = Path(tmp)
        for name in ('run', 'cache', 'config/zellij', 'sock', 'data'):
            (root / name).mkdir(parents=True, mode=0o700)
        (root / 'config/zellij/config.kdl').write_text(
            'show_startup_tips false\nshow_release_notes false\n'
            'default_shell "/bin/sh"\ndefault_layout "compact"\n')
        env = {'HOME': str(root), 'XDG_RUNTIME_DIR': str(root / 'run'),
               'XDG_CONFIG_HOME': str(root / 'config'), 'XDG_CACHE_HOME': str(root / 'cache'),
               'XDG_DATA_HOME': str(root / 'data'), 'ZELLIJ_SOCKET_DIR': str(root / 'sock'),
               'PATH': '/usr/bin:/bin', 'SHELL': '/bin/sh', 'LANG': 'C.UTF-8',
               'TERM': 'xterm-256color', 'WAYLAND_DISPLAY': str(display)}
        opt_in = {**env, 'ZELLIJ_EXPERIMENTAL_READER_LAB': str(lab)}
        windows, helpers, logs = {}, {}, []

        def cli(*args):
            return subprocess.run([str(binary), *args], env=env, cwd=root,
                                  stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                  stderr=subprocess.STDOUT, text=True, timeout=5, check=True)

        def launch(name):
            log = (root / f'{name}.log').open('w')
            logs.append(log)
            window = subprocess.Popen([str(binary), 'terminal', '--create', '--standalone',
                                       '--record', str(root / f'{name}.jsonl'),
                                       '-T', f'R6 disposable {name}', name, '--', '/bin/sh'],
                                      env=opt_in, cwd=root, stdin=subprocess.DEVNULL,
                                      stdout=log, stderr=log, start_new_session=True)
            windows[name] = window

            def ready():
                if window.poll() is not None:
                    raise RuntimeError(f'{name} window exited early ({window.returncode})')
                children = helper_children(window.pid, lab)
                return children[0] if len(children) == 1 else None

            helpers[name] = wait_for(ready, 12, f'{name} owns exactly one render helper')
            wait_for(lambda: frames(root / f'{name}.jsonl') > 0, 12, f'{name} initial render')

        def probe(name, label):
            marker = root / label
            command = (f"printf '%s\\n' {shlex.quote(label)}; "
                       f"printf %s {shlex.quote(label)} > {shlex.quote(str(marker))}")
            started = time.monotonic()
            cli('-s', name, 'action', 'write-chars', '-p', 'terminal_0', command)
            cli('-s', name, 'action', 'write', '-p', 'terminal_0', '13')
            wait_for(lambda: marker.is_file() and marker.read_text() == label, 5, label)
            return round((time.monotonic() - started) * 1000, 3)

        try:
            launch('affected')
            launch('healthy')
            probes = {n: probe(n, f'{n}-before') for n in windows}
            healthy_record = root / 'healthy.jsonl'
            before = frames(healthy_record)
            # This fd identifies our exact process even if the numeric PID is reused.
            pid = helpers['affected']
            child = os.pidfd_open(pid)
            try:
                start = time.monotonic()
                signal.pidfd_send_signal(child, signal.SIGSTOP if failure == 'pause' else signal.SIGKILL)
                probes['affected_trigger'] = probe('affected', 'affected-trigger')
                probes['healthy_during'] = probe('healthy', 'healthy-during')
                wait_for(lambda: not Path(f'/proc/{pid}').exists(), 6,
                         'only the failed helper reaped by its owner')
                recovery = (time.monotonic() - start) * 1000
            finally:
                os.close(child)
            assert helper_children(windows['healthy'].pid, lab) == [helpers['healthy']]
            assert windows['healthy'].poll() is None
            probes['affected_shell_after'] = probe('affected', 'affected-shell-after')
            probes['healthy_after'] = probe('healthy', 'healthy-after')
            wait_for(lambda: frames(healthy_record) > before, 8, 'surviving window receives fresh render')
            after = frames(healthy_record)
            # The affected connection must not silently launch another helper.
            assert not helper_children(windows['affected'].pid, lab)
            return {'failure': failure, 'failed_helper_cleanup_ms': round(recovery, 3),
                    'healthy_render_count_before': before, 'healthy_render_count_after': after,
                    'cli_to_shell_ms': probes, 'other_window_and_both_shells_survived': True}
        finally:
            for name in windows:
                try:
                    cli('kill-session', name)
                except (OSError, subprocess.SubprocessError):
                    pass
            for name, window in windows.items():
                if window.poll() is None:
                    window.terminate()
                try:
                    window.wait(timeout=4)
                except subprocess.TimeoutExpired:
                    window.kill()
                    window.wait(timeout=4)
            for log in logs:
                log.close()
            wait_for(lambda: not socket_pids(root), 6, 'all disposable sockets removed')
            # Verify the exact helper PIDs vanished, including the healthy one.
            for pid in helpers.values():
                wait_for(lambda: not Path(f'/proc/{pid}').exists(), 6, 'helper process removed')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--helper', type=Path, required=True)
    parser.add_argument('--display', type=Path, required=True)
    parser.add_argument('--failure', choices=('pause', 'kill'), required=True)
    args = parser.parse_args()
    if not args.display.is_absolute() or not args.display.is_socket():
        parser.error('a real absolute Wayland socket is required')
    print(json.dumps(run(args.binary.resolve(strict=True), args.helper.resolve(strict=True),
                         args.display, args.failure), indent=2, sort_keys=True))


if __name__ == '__main__':
    main()
