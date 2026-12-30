#!/usr/bin/env python3
"""Repeated same-binary baseline/broker desktop comparison on real Wayland.

The opt-in presentation probe observes the actual window surface. This uses
synthetic PTY writes, not physical input, and reports CLI-to-shell latency and
idle context switches separately from hardware wakeups. No recordings or user
sessions are used; the script never changes the compositor's output mode.
"""
import argparse
import json
import os
from pathlib import Path
import re
import runpy
import shlex
import statistics
import subprocess
import tempfile
import threading
import time

base = runpy.run_path(str(Path(__file__).with_name('test-slow-consumer.py')))
live = runpy.run_path(str(Path(__file__).with_name('test-live-reader-broker.py')))
wait_for, socket_pids, rss_kib = base['wait_for'], base['socket_pids'], base['rss_kib']
helper_children = live['helper_children']


def percentile(values, fraction):
    ordered = sorted(values)
    if not ordered:
        return None
    n = min(len(ordered)-1, max(0, int(len(ordered)*fraction + .999999)-1))
    return round(ordered[n], 3)


def summary(values):
    return {'samples': len(values), 'p50': percentile(values,.5),
            'p95': percentile(values,.95), 'p99': percentile(values,.99)}


def read_stats(pid):
    # /proc/PID/stat aggregates CPU over the whole process. The per-thread
    # context switches are a scheduling proxy, not hardware wakeups.
    fields = Path(f'/proc/{pid}/stat').read_text().rsplit(')',1)[1].split()
    ticks = int(fields[11]) + int(fields[12])
    threads = {}
    for status in Path(f'/proc/{pid}/task').glob('*/status'):
        try:
            vals = {line.split(':',1)[0]: int(line.split(':',1)[1])
                    for line in status.read_text().splitlines()
                    if line.startswith(('voluntary_ctxt_switches:', 'nonvoluntary_ctxt_switches:'))}
            threads[status.parent.name] = (vals['voluntary_ctxt_switches'], vals['nonvoluntary_ctxt_switches'])
        except (FileNotFoundError, ProcessLookupError, KeyError):
            pass
    return ticks, threads


def snapshot(pids):
    return {name: read_stats(pid) for name,pid in pids.items()}


def delta(before, after):
    result = {}
    for name,(ticks, threads) in before.items():
        end_ticks, end_threads = after[name]
        retained = threads.keys() & end_threads.keys()
        result[name] = {'cpu_ms': round((end_ticks-ticks)*1000/os.sysconf('SC_CLK_TCK'),3),
                        'voluntary_switches': sum(end_threads[t][0]-threads[t][0] for t in retained),
                        'involuntary_switches': sum(end_threads[t][1]-threads[t][1] for t in retained),
                        'threads_before': len(threads), 'threads_after': len(end_threads),
                        'threads_matched': len(retained)}
    return result


def idle_counters():
    """System-wide kernel cpuidle counters. Exclude busy polling."""
    start = time.monotonic_ns()
    rows = {}
    for state in Path('/sys/devices/system/cpu').glob('cpu[0-9]*/cpuidle/state*'):
        name = (state/'name').read_text().strip()
        if name != 'POLL':
            key = (state.parents[1].name, state.name, name)
            rows[key] = tuple(int((state/field).read_text()) for field in ('usage', 'time'))
    if not rows:
        raise RuntimeError('no readable CPU idle states')
    return (start + time.monotonic_ns()) // 2, rows


def idle_delta(before, after):
    if before[1].keys() != after[1].keys() or after[0] <= before[0]:
        raise RuntimeError('CPU topology or clock changed during idle measurement')
    states = {}
    for key, initial in before[1].items():
        entries, us = (end - start for start, end in zip(initial, after[1][key]))
        if min(entries, us) < 0:
            raise RuntimeError('CPU idle counter reset')
        totals = states.setdefault(key[2], {'entries': 0, 'time_us': 0})
        totals['entries'] += entries
        totals['time_us'] += us
    return {'seconds': (after[0]-before[0])/1e9, 'states': states,
            'logical_cpus': len({key[0] for key in before[1]})}


def events(log):
    out = []
    for line in log.read_text(errors='replace').splitlines():
        if line.startswith('R6_'):
            kind = line.split(' ',1)[0]
            out.append((kind,{k:int(v) for k,v in re.findall(r'(\w+)=(\d+)',line)}))
    return out


def sway_window(title, pid, position=False):
    # Find only the exact, test-owned window by title and PID. Optional
    # positioning operates only on that container, never the active workspace.
    configured=os.environ.get('SWAYSOCK')
    candidates = [Path(configured)] if configured else list(Path(f'/run/user/{os.getuid()}').glob('sway-ipc.*.sock'))
    if len(candidates)!=1:
        return None
    def ipc(*args):
        return json.loads(subprocess.run(['swaymsg','-s',str(candidates[0]),*args],
                          capture_output=True,text=True,check=True,timeout=3).stdout)
    try:
        tree=ipc('-t','get_tree')
        stack=[(tree,None)]
        while stack:
            node, workspace=stack.pop()
            if node.get('type')=='workspace':
                workspace=node.get('name')
            if node.get('name')==title and node.get('pid')==pid:
                if position:
                    con=int(node['id'])
                    replies=ipc(f'[con_id={con}] floating enable, move container to workspace current, resize set width 1000 px height 600 px, move position center')
                    if not all(reply.get('success') for reply in replies):
                        raise RuntimeError('could not position the exact test window')
                    time.sleep(.2)
                    return sway_window(title,pid,False)
                r=node['rect']
                workspaces=ipc('-t','get_workspaces')
                visible=any(w.get('name')==workspace and w.get('visible') for w in workspaces)
                return {'width':r['width'],'height':r['height'],'workspace_visible':visible,'window_visible':node.get('visible'),'focused':node.get('focused',False)}
            stack.extend((child,workspace) for child in node.get('nodes',[]))
            stack.extend((child,workspace) for child in node.get('floating_nodes',[]))
    except (OSError,ValueError,KeyError,subprocess.SubprocessError):
        return None
    return None


PRODUCER='''import json, pathlib, sys, time
hz=int(sys.argv[1]); count=int(sys.argv[2]); output=pathlib.Path(sys.argv[3]); start=time.monotonic_ns()
for n in range(count):
    row=bytes([65+n%26])*78+b"\\r\\n"
    sys.stdout.buffer.write(b"\\x1b[H"+row*24); sys.stdout.buffer.flush()
    remaining=(start+(n+1)*1_000_000_000/hz-time.monotonic_ns())/1_000_000_000
    if remaining>0: time.sleep(remaining)
temp=output.with_suffix(".tmp")
temp.write_text(json.dumps({"start_ns":start,"end_ns":time.monotonic_ns(),"updates":count}))
temp.replace(output)
'''


def run(binary, lab, display, mode, hz, seconds, idle_sec, trial, position, system_idle=False):
    with tempfile.TemporaryDirectory(prefix='zr6perf-') as tmp:
        root=Path(tmp)
        for name in ('run','cache','config/zellij','sock','data','tmp'):
            (root/name).mkdir(parents=True,mode=0o700)
        # A fresh desktop otherwise opens a floating Welcome plugin that consumes keys.
        (root/'data/zellij').mkdir()
        (root/'data/zellij/desktop_integration.json').write_text(json.dumps({
            'flags': ['WelcomeCardShown', 'MissingServicesShown']}))
        (root/'config/zellij/config.kdl').write_text(
            'show_setup_screen false\nshow_startup_tips false\nshow_release_notes false\n'
            'default_shell "/bin/sh"\ndefault_layout "compact"\n')
        env={'HOME':str(root),'XDG_RUNTIME_DIR':str(root/'run'),
             'XDG_CONFIG_HOME':str(root/'config'),'XDG_CACHE_HOME':str(root/'cache'),
             'XDG_DATA_HOME':str(root/'data'),'TMPDIR':str(root/'tmp'),'ZELLIJ_SOCKET_DIR':str(root/'sock'),
             'PATH':'/usr/bin:/bin','SHELL':'/bin/sh','LANG':'C.UTF-8',
             'TERM':'xterm-256color','WAYLAND_DISPLAY':str(display)}
        window_env={**env,'ZELLIJ_EXPERIMENTAL_PRESENTATION':'1'}
        if mode=='broker':
            window_env['ZELLIJ_EXPERIMENTAL_READER_LAB']=str(lab)
            window_env['ZELLIJ_EXPERIMENTAL_READER_DIAGNOSTIC']='1'
        title=f'R6 benchmark {mode} {hz} trial {trial}'
        logfile=root/'window.log'
        log=logfile.open('w')
        window=subprocess.Popen([str(binary),'terminal','--create','--standalone',
                                 '--startup-mode','windowed','-T',title,'bench','--','/bin/sh'],
                                env=window_env,cwd=root,stdin=subprocess.DEVNULL,
                                stdout=log,stderr=log,start_new_session=True)
        pids={'window':window.pid}; peak={}; stop=threading.Event(); sampler=None

        def cli(*args,check=True):
            return subprocess.run([str(binary),*args],env=env,cwd=root,stdin=subprocess.DEVNULL,
                                  stdout=subprocess.PIPE,stderr=subprocess.STDOUT,text=True,timeout=5,check=check)

        def write(command):
            cli('-s','bench','action','write-chars','-p','terminal_0',command)
            cli('-s','bench','action','write','-p','terminal_0','13')

        def probe(label):
            path=root/label; start=time.monotonic_ns()
            write(f'printf %s {shlex.quote(label)} > {shlex.quote(str(path))}')
            wait_for(lambda:path.is_file() and path.read_text()==label,5,label)
            return (time.monotonic_ns()-start)/1e6

        def producer(count,label):
            path=root/f'{label}.json'
            write(f'python3 {shlex.quote(str(root/"producer.py"))} {hz} {count} {shlex.quote(str(path))} 2> {shlex.quote(str(root/"producer.err"))}')
            wait_for(path.is_file,seconds+10,label)
            return json.loads(path.read_text())

        def sample():
            while not stop.is_set():
                values={n:rss_kib(pid) for n,pid in pids.items()}
                values['sum']=sum(values.values())
                for name,val in values.items(): peak[name]=max(peak.get(name,0),val)
                stop.wait(.05)

        try:
            def ready():
                if window.poll() is not None: raise RuntimeError('window exited early')
                found=socket_pids(root)
                if len(found)!=1: return None
                ready=cli('-s','bench','action','list-panes','-a',check=False)
                return next(iter(found)) if ready.returncode==0 and 'terminal_0' in ready.stdout else None
            pids['server']=wait_for(ready,12,'disposable server')
            if mode=='broker':
                def helper():
                    children=helper_children(window.pid,lab)
                    return children[0] if len(children)==1 else None
                pids['helper']=wait_for(helper,12,'one render helper')
            else:
                assert not helper_children(window.pid,lab)
            wait_for(lambda:any(k=='R6_PRESENT_READY' for k,_ in events(logfile)),12,'presentation protocol')
            if position:
                wait_for(lambda:sway_window(title,window.pid),5,'exact test window in Sway tree')
                positioned=sway_window(title,window.pid,True)
                if not positioned or not positioned['workspace_visible'] or positioned['window_visible'] is False:
                    raise RuntimeError('test window is not on a visible workspace')
            probe('shell-ready')
            panes = cli('-s','bench','action','list-panes','-a').stdout
            if re.search(r'plugin_\d+\s+plugin\s+Welcome\s+about\s+', panes):
                raise RuntimeError('onboarding popup is covering the test pane')
            (root/'producer.py').write_text(PRODUCER)
            producer(min(30,hz),'warmup')
            time.sleep(.5)
            wait_for(lambda:any(k=='R6_PRESENT' for k,_ in events(logfile)),12,'actual compositor feedback')
            geometry=sway_window(title,window.pid)
            if mode=='broker':
                new_helpers=helper_children(window.pid,lab)
                if new_helpers != [pids['helper']]:
                    raise RuntimeError(f'broker helper exited or restarted during warmup; before={pids}, now={new_helpers}')
            counters = idle_counters() if system_idle else None
            idle_start=snapshot(pids); start_idle=time.monotonic_ns()
            time.sleep(idle_sec)
            idle_end=snapshot(pids); end_idle=time.monotonic_ns()
            idle_system = idle_delta(counters, idle_counters()) if system_idle else None
            sampler=threading.Thread(target=sample,daemon=True); sampler.start()
            work_start=snapshot(pids)
            work=producer(int(hz*seconds),'measurement')
            time.sleep(.5)  # drain the last presentation feedback before measuring
            work_end=snapshot(pids)
            stop.set(); sampler.join(timeout=1)
            input_ms=[probe(f'input-{n}') for n in range(5)]
            time.sleep(.2)
            if 'buffer swap failed' in logfile.read_text(errors='replace'):
                raise RuntimeError('EGL buffer swap failed during measurement')
            final_geometry=sway_window(title,window.pid)
            if geometry and final_geometry and (not final_geometry['workspace_visible'] or final_geometry['window_visible'] is False or geometry['width']!=final_geometry['width'] or geometry['height']!=final_geometry['height']):
                raise RuntimeError('test window moved offscreen or changed size during the sample')
            log_events=events(logfile)
            start,end=work['start_ns'],work['end_ns']
            frame_times=sorted(v['at'] for k,v in log_events if k=='R6_FRAME' and start<=v['at']<=end)
            requested=[v for k,v in log_events if k=='R6_SWAP' and start<=v['request']<=end]
            swaps={v['swap'] for v in requested}
            presented=[v for k,v in log_events if k=='R6_PRESENT' and v['swap'] in swaps]
            discarded=[v for k,v in log_events if k=='R6_DISCARDED' and v['swap'] in swaps]
            if len(frame_times)<2 or len(presented)<2:
                raise RuntimeError(f'insufficient actual frame measurements: {len(frame_times)}, {len(presented)}')
            if any(k in ('R6_READER_FAILURE', 'R6_PRESENT_UNAVAILABLE', 'R6_PRESENT_SKIPPED')
                   for k,_ in log_events):
                raise RuntimeError('incomplete presentation probe or reader failure')
            if len(swaps) != len(requested) or sorted(swaps) != sorted(
                    v['swap'] for v in presented + discarded):
                raise RuntimeError('missing or duplicate presentation feedback')
            actual=sorted(v['at'] for v in presented)
            interval=lambda xs:[(b-a)/1e6 for a,b in zip(xs,xs[1:])]
            return {'mode':mode,'requested_hz':hz,'trial':trial,'geometry':geometry,
                    'producer':work,'idle_seconds':(end_idle-start_idle)/1e9,
                    'system_idle':idle_system, 'idle':delta(idle_start,idle_end),'active':delta(work_start,work_end),
                    'peak_rss_kib':peak,'cli_to_shell_ms':input_ms,
                    'frame_arrival_ms':interval(frame_times),'actual_presentation_interval_ms':interval(actual),
                    'swap_to_presentation_ms':[(v['at']-v['request'])/1e6 for v in presented],
                    'applied_to_presentation_ms':[(v['at']-v['applied'])/1e6 for v in presented if v['applied']],
                    'compositor_refresh_ns':sorted(set(v['refresh'] for v in presented)),
                    'swaps_requested':len(swaps),'presented':len(presented),'discarded':len(discarded),
                    'unaccounted_swaps':len(swaps)-len(presented)-len(discarded)}
        except Exception:
            debug = [line for line in logfile.read_text(errors='replace').splitlines() if line.startswith('R6_') or 'buffer swap failed' in line or 'reader' in line.lower() or 'broker' in line.lower()]
            print('Measurement diagnostic:', '\n'.join(debug[-35:]), flush=True)
            for private_log in (root/'tmp').glob('*/*/*.log'):
                relevant=[line for line in private_log.read_text(errors='replace').splitlines() if any(key in line.lower() for key in ('experimental render helper','reader sandbox','disconnected','failed to render','receiver'))]
                if relevant: print('Isolated diagnostic:', '\n'.join(relevant[-25:]),flush=True)
            err=root/'producer.err'
            if err.exists(): print('Synthetic producer stderr:',err.read_text(errors='replace'),flush=True)
            raise
        finally:
            stop.set()
            if sampler is not None: sampler.join(timeout=1)
            try: cli('kill-session','bench',check=False)
            except (OSError,subprocess.SubprocessError): pass
            try: window.wait(timeout=4)
            except subprocess.TimeoutExpired:
                window.terminate()
                try: window.wait(timeout=3)
                except subprocess.TimeoutExpired: window.kill(); window.wait(timeout=3)
            log.close()
            wait_for(lambda:not socket_pids(root),6,'disposable socket cleanup')
            for name,pid in pids.items():
                wait_for(lambda:not Path(f'/proc/{pid}').exists(),6,f'{name} process cleanup')


def aggregate(runs):
    out=[]
    for hz in sorted({r['requested_hz'] for r in runs}):
        for mode in ('baseline','broker'):
            group=[r for r in runs if r['requested_hz']==hz and r['mode']==mode]
            if not group: continue
            item={'hz':hz,'mode':mode,'runs':len(group)}
            for key in ('cli_to_shell_ms','frame_arrival_ms','actual_presentation_interval_ms',
                        'swap_to_presentation_ms','applied_to_presentation_ms'):
                item[key]=summary([x for r in group for x in r[key]])
            item['active_cpu_ms_median']=round(statistics.median(sum(x['cpu_ms'] for x in r['active'].values()) for r in group),3)
            item['idle_cpu_ms_median']=round(statistics.median(sum(x['cpu_ms'] for x in r['idle'].values()) for r in group),3)
            item['idle_voluntary_switches_median']=statistics.median(sum(x['voluntary_switches'] for x in r['idle'].values()) for r in group)
            item['peak_rss_kib_max']=max(r['peak_rss_kib']['sum'] for r in group)
            for key in ('swaps_requested','presented','discarded','unaccounted_swaps'):
                item[key]=sum(r[key] for r in group)
            if all(r.get('system_idle') for r in group):
                item['system_idle_entries_per_second_median'] = round(statistics.median(
                    sum(state['entries'] for state in r['system_idle']['states'].values())
                    / r['system_idle']['seconds'] for r in group), 3)
            out.append(item)
    return out


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary',type=Path,required=True); parser.add_argument('--helper',type=Path,required=True)
    parser.add_argument('--display',type=Path,required=True); parser.add_argument('--repeats',type=int,default=3)
    parser.add_argument('--seconds',type=float,default=4); parser.add_argument('--idle',type=float,default=6)
    parser.add_argument('--hz',type=int,choices=(60,120),nargs='+',default=[60,120])
    parser.add_argument('--output',type=Path,required=True)
    parser.add_argument('--position-test-window',action='store_true',help='float and position only the exact test-owned window on the current Sway workspace')
    parser.add_argument('--system-idle', action='store_true',
                        help='record system-wide CPU idle entries and residency, including unrelated tasks')
    args=parser.parse_args()
    if not 1<=args.repeats<=6 or not 1<=args.seconds<=10 or not 2<=args.idle<=30: parser.error('bounds: repeats 1..6; seconds 1..10; idle 2..30')
    if not args.display.is_absolute() or not args.display.is_socket(): parser.error('real absolute Wayland socket required')
    binary=args.binary.resolve(strict=True); lab=args.helper.resolve(strict=True)
    runs=[]
    for trial in range(1,args.repeats+1):
        for hz in args.hz:
            for mode in (('baseline','broker') if trial%2 else ('broker','baseline')):
                result=run(binary,lab,args.display,mode,hz,args.seconds,args.idle,trial,args.position_test_window,args.system_idle); runs.append(result)
                args.output.write_text(json.dumps({'runs':runs,'summary':aggregate(runs)},indent=2,sort_keys=True))
                print(f'{trial} {hz} {mode}: {result["presented"]}/{result["swaps_requested"]} compositor feedbacks',flush=True)
    print(json.dumps(aggregate(runs),indent=2,sort_keys=True))


if __name__=='__main__': main()
