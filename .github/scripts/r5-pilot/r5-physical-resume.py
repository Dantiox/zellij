#!/usr/bin/env python3
"""Read-only mirror of the deployed power collector into an isolated fixture.

The authorizing caller triggers actual suspend separately. This process never
suspends the host, modifies the real cache, or accesses real terminal sessions.
"""
import ctypes
import json
import os
from pathlib import Path
import runpy
import select
import shutil
import signal
import struct
import subprocess
import sys
import time

root=Path(sys.argv[1])
binary=Path(sys.argv[2])
real=Path(sys.argv[3]).resolve(strict=True)
source_plugin=Path(sys.argv[4])
base=runpy.run_path(str(Path(__file__).parents[1]/'test-slow-consumer.py'))
wait_for=base['wait_for']
now=time.monotonic_ns
boot=lambda:time.clock_gettime_ns(time.CLOCK_BOOTTIME)

def atomic(path, value):
    temp=path.with_name(path.name+'.tmp')
    temp.write_bytes(value)
    temp.replace(path)

def stats():
    idle={}
    for path in Path('/sys/devices/system/cpu').glob('cpu[0-9]*/cpuidle/state*/usage'):
        try: idle[str(path.relative_to('/sys/devices/system/cpu'))]=int(path.read_text())
        except OSError: pass
    return {'mono':now(),'boot':boot(),'wakeup_count':int(Path('/sys/power/wakeup_count').read_text()),
            'cpuidle_entries':idle}

def frames(path):
    if not path.exists(): return []
    out=[]
    for line in path.read_text(errors='replace').splitlines():
        try:
            record=json.loads(line)
            raw=bytes(record['msg']['RenderFrame']['frame'])
            offset,size=struct.unpack_from('<II',raw,24)
            cell_text=''.join(chr(c) if c<=0x10ffff else ' ' for c in
                              (struct.unpack_from('<I',raw,i)[0] for i in range(offset,offset+size,20)))
            out.append((record['ts_us'],cell_text))
        except (KeyError,ValueError,TypeError,struct.error): pass
    return out

for name in ('run','cache','config/zellij/plugins','sock','data','tmp'):
    (root/name).mkdir(parents=True,mode=0o700,exist_ok=True)
plugin=root/'config/zellij/plugins/zjstatus-minute.wasm'
shutil.copyfile(source_plugin,plugin)
cache=root/'cache/zellij'/('file:'+str(plugin))/'plugin_cache'
cache.mkdir(parents=True,mode=0o700)
atomic(cache/'status','11°C ↓11% ~1:11'.encode())
atomic(cache/'refresh',b'')
layout=root/'layout.kdl'
layout.write_text('layout { pane size=1 borderless=true { plugin location="file:'+str(plugin)+'"; }; pane command="/bin/sh"; }\n')
(root/'config/zellij/config.kdl').write_text('show_startup_tips false\nshow_release_notes false\ndefault_shell "/bin/sh"\n')
env={'HOME':str(root),'XDG_RUNTIME_DIR':str(root/'run'),'XDG_CONFIG_HOME':str(root/'config'),
     'XDG_CACHE_HOME':str(root/'cache'),'XDG_DATA_HOME':str(root/'data'),'TMPDIR':str(root/'tmp'),
     'ZELLIJ_SOCKET_DIR':str(root/'sock'),'PATH':'/usr/bin:/bin','SHELL':'/bin/sh','LANG':'C.UTF-8','TERM':'xterm-256color'}
record=root/'frame.jsonl'; log=(root/'fixture.log').open('w')
spawn_started=now()
proc=subprocess.Popen([str(binary),'--layout',str(layout),'terminal','--headless','--create',
                       '--record',str(record),'--rows','20','--cols','90','--duration-secs','175','r5resume'],
                      env=env,cwd=root,stdin=subprocess.DEVNULL,stdout=log,stderr=log)
bus=subprocess.Popen(['/usr/bin/gdbus','monitor','--system','--dest','org.freedesktop.login1',
                      '--object-path','/org/freedesktop/login1'],
                     stdout=subprocess.PIPE,stderr=subprocess.DEVNULL)
lib=ctypes.CDLL(None,use_errno=True)
fd=lib.inotify_init1(os.O_NONBLOCK|os.O_CLOEXEC)
if fd<0: raise OSError(ctypes.get_errno(),'inotify_init1')
if lib.inotify_add_watch(fd,os.fsencode(real),0x00000008|0x00000080|0x00000100)<0:
    raise OSError(ctypes.get_errno(),'inotify_add_watch')
result={'phase':'starting'}
try:
    wait_for(lambda:any('°C' in text for _,text in frames(record)),14,'disposable widget frame')
    atomic(cache/'status','11°C ↓11% ~1:11'.encode())
    atomic(cache/'refresh',b'')
    try:
        wait_for(lambda:any('11°C' in text and '11%' in text for _,text in frames(record)),4,'stale disposable widget frame')
        result['stale_widget_verified']=True
    except Exception:
        result['stale_widget_verified']=False
    stale=frames(record)[-1][0]
    stale_observed=now()
    initial=(real/'refresh').stat().st_mtime_ns
    result.update(phase='ready',before=stats(),refresh_before_ns=initial,stale_frame_ts_us=stale,
                  recorder_spawn_started_ns=spawn_started,stale_frame_observed_ns=stale_observed)
    atomic(root/'result.json',json.dumps(result).encode())
    resume=None; sleep_signal=None; cache_event=None; expected=None; copied=None
    last_mono=now(); last_boot=boot(); deadline=boot()+150_000_000_000
    backlog=b''
    while boot()<deadline:
        readable,_,_=select.select([fd,bus.stdout],[],[],.25)
        current=now(); current_boot=boot()
        if current_boot-last_boot-(current-last_mono)>500_000_000:
            resume=resume or current
            result['clock_sleep_jump_ns']=current_boot-last_boot-(current-last_mono)
        last_mono,last_boot=current,current_boot
        if bus.stdout in readable:
            chunk=os.read(bus.stdout.fileno(),65536)
            if chunk:
                backlog+=chunk
                while b'\n' in backlog:
                    line,backlog=backlog.split(b'\n',1)
                    if b'PrepareForSleep' in line and b'true' in line:
                        sleep_signal=current
                        initial=(real/'refresh').stat().st_mtime_ns
                        cache_event=None
                        result['refresh_at_sleep_ns']=initial
                    if b'PrepareForSleep' in line and b'false' in line:
                        result['logind_resume_observed_ns']=current
                        resume=resume or current
        if fd in readable:
            try: os.read(fd,65536)
            except BlockingIOError: pass
            mtime=(real/'refresh').stat().st_mtime_ns
            if mtime!=initial:
                cache_event=current
                result['refresh_after_ns']=mtime
        if resume is not None and cache_event is not None and copied is None:
            data=(real/'status').read_bytes()
            # Preserve the actual fresh collector data, but do not expose it
            # in the reported measurement or write to the real cache.
            expected=data.decode(errors='replace').strip()
            atomic(cache/'status',data)
            atomic(cache/'refresh',b'')
            copied=now()
            result.update(phase='mirrored',resume_observed_ns=resume,cache_observed_ns=cache_event,
                          mirror_ns=copied,sleep_signal_observed_ns=sleep_signal)
            atomic(root/'result.json',json.dumps(result).encode())
        if copied:
            if now()-copied>10_000_000_000:
                result.update(phase='cache-only',after=stats())
                atomic(root/'result.json',json.dumps(result).encode())
                break
            matched=[ts for ts,text in frames(record) if ts>stale and expected in text]
            if matched:
                result.update(phase='complete',first_fresh_recorded_observed_ns=now(),
                              first_fresh_recorded_ts_us=min(matched),after=stats())
                atomic(root/'result.json',json.dumps(result).encode())
                break
    else:
        result.update(phase='timeout',resume_observed_ns=resume,cache_observed_ns=cache_event,
                      sleep_signal_observed_ns=sleep_signal,after=stats())
        atomic(root/'result.json',json.dumps(result).encode())
except Exception as error:
    result.update(phase='error',error=str(error))
    atomic(root/'result.json',json.dumps(result).encode())
    raise
finally:
    try: subprocess.run([str(binary),'kill-session','r5resume'],env=env,cwd=root,
                         stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,timeout=5)
    except (OSError,subprocess.SubprocessError): pass
    for p in (proc,bus):
        if p.poll() is None:
            p.terminate()
            try: p.wait(timeout=3)
            except subprocess.TimeoutExpired: p.kill(); p.wait()
    # Recorder buffers can obscure a small frame until normal teardown.
    # Check the flushed record as well, but distinguish this from live
    # observation and bound its monotonic event time using the recorder's
    # spawn and verified pre-sleep frame observation.
    if result.get('phase') == 'cache-only' and expected:
        matched=[ts for ts,text in frames(record) if ts>stale and expected in text]
        if matched:
            ts=min(matched)
            lower=max(copied,spawn_started+ts*1000)
            upper=stale_observed+(ts-stale)*1000
            if upper>=lower:
                result.update(phase='complete-after-flush',first_fresh_recorded_ts_us=ts,
                              fresh_frame_event_lower_ns=lower,fresh_frame_event_upper_ns=upper)
                atomic(root/'result.json',json.dumps(result).encode())
    os.close(fd); log.close()
