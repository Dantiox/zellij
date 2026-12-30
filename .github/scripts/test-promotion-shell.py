#!/usr/bin/env python3
"""Promotion shell checks using only synthetic credentials, local network and data.

Must be run with an absolute Wayland socket (a disposable nested compositor is OK).
No installed client configuration or container storage is used.
"""
import argparse
import getpass
import json
import os
from pathlib import Path
import runpy
import shlex
import shutil
import socket
import subprocess
import tempfile
import time

base=runpy.run_path(str(Path(__file__).with_name('test-slow-consumer.py')))
wait_for, socket_pids=base['wait_for'],base['socket_pids']

def execute(args, **kw):
    return subprocess.run([str(x) for x in args],check=True,text=True,capture_output=True,timeout=10,**kw)

def shellquote(*args):
    return ' '.join(shlex.quote(str(x)) for x in args)

def run(binary, display, helper, scratch):
    results={}
    with tempfile.TemporaryDirectory(prefix='.zrp-',dir=scratch) as tmp:
        root=Path(tmp)
        for name in ('run','cache','config/zellij','sock','data','tmp','keys','git','rootfs'):
            (root/name).mkdir(parents=True,mode=0o700)
        (root/'config/zellij/config.kdl').write_text('show_startup_tips false\nshow_release_notes false\ndefault_shell "/bin/sh"\ndefault_layout "compact"\n')
        env={'HOME':str(root),'XDG_RUNTIME_DIR':str(root/'run'),'XDG_CONFIG_HOME':str(root/'config'),
             'XDG_CACHE_HOME':str(root/'cache'),'XDG_DATA_HOME':str(root/'data'),'TMPDIR':str(root/'tmp'),
             'ZELLIJ_SOCKET_DIR':str(root/'sock'),'PATH':'/usr/bin:/bin','SHELL':'/bin/sh',
             'LANG':'C.UTF-8','TERM':'xterm-256color','WAYLAND_DISPLAY':str(display),'GIT_CONFIG_NOSYSTEM':'1'}
        winenv=dict(env)
        if helper: winenv['ZELLIJ_EXPERIMENTAL_READER_LAB']=str(helper)
        keys=root/'keys'
        for name in ('host','client','sign'):
            execute(['/usr/bin/ssh-keygen','-q','-t','ed25519','-N','','-C','synthetic', '-f',keys/name],env=env)
        shutil.copyfile(keys/'client.pub',keys/'authorized_keys')
        (keys/'authorized_keys').chmod(0o600)
        with socket.socket() as sock:
            sock.bind(('127.0.0.1',0))
            port=sock.getsockname()[1]
        username=getpass.getuser()
        (keys/'sshd_config').write_text(
            f'ListenAddress 127.0.0.1\nPort {port}\nHostKey {keys}/host\nPidFile {keys}/pid\n'
            f'AuthorizedKeysFile {keys}/authorized_keys\nPasswordAuthentication no\n'
            f'KbdInteractiveAuthentication no\nUsePAM no\nAllowUsers {username}\nSubsystem sftp internal-sftp\n')
        hostpub=(keys/'host.pub').read_text().split()[:2]
        (keys/'known_hosts').write_text(f"[127.0.0.1]:{port} {' '.join(hostpub)}\n")
        sshopts=['-F','/dev/null','-o','BatchMode=yes','-o','IdentitiesOnly=yes',
                 '-o','StrictHostKeyChecking=yes','-o',f'UserKnownHostsFile={keys}/known_hosts',
                 '-o','GlobalKnownHostsFile=/dev/null','-o','ConnectTimeout=3','-i',keys/'client']
        sshd=None; window=None
        log=(root/'window.log').open('w'); sshlog=(root/'sshd.log').open('w')
        def cli(*args):
            return execute([binary,*args],env=env,cwd=root)
        def pane(name, command, timeout=30):
            marker=root/f'{name}.status'
            out=root/f'{name}.out'
            quoted=f'({command}) > {shlex.quote(str(out))} 2>&1; printf "%s" "$?" > {shlex.quote(str(marker)+".tmp")}; mv {shlex.quote(str(marker)+".tmp")} {shlex.quote(str(marker))}'
            cli('-s','promo','action','write-chars','-p','terminal_0',quoted)
            cli('-s','promo','action','write','-p','terminal_0','13')
            wait_for(marker.is_file,timeout,name)
            result={'exit_status':int(marker.read_text()),'output':out.read_text(errors='replace')[-3000:]}
            results[name]=result
            print(name, result['exit_status'],flush=True)
            return result
        try:
            window=subprocess.Popen([str(binary),'terminal','--create','--standalone','--startup-mode','windowed',
                                     '-T','R6 isolated promotion','promo','--','/bin/sh'],env=winenv,cwd=root,
                                     stdin=subprocess.DEVNULL,stdout=log,stderr=log,start_new_session=True)
            def ready():
                if window.poll() is not None: raise RuntimeError('window exited early')
                if len(socket_pids(root))!=1: return False
                try: return 'terminal_0' in cli('-s','promo','action','list-panes','-a').stdout
                except subprocess.CalledProcessError: return False
            wait_for(ready,12,'disposable server')
            pane('shell-privileges','id -u; grep -E "^(NoNewPrivs|CapEff):" /proc/self/status')
            results['host-uid']=os.getuid()
            results['host-privileges']={line.split(':',1)[0]:line.split(':',1)[1].strip() for line in Path('/proc/self/status').read_text().splitlines() if line.startswith(('CapEff:', 'NoNewPrivs:'))}
            execute(['/usr/bin/sshd','-t','-f',keys/'sshd_config'],env=env)
            sshd=subprocess.Popen(['/usr/bin/sshd','-D','-e','-f',str(keys/'sshd_config')],env=env,
                                  stdin=subprocess.DEVNULL,stdout=sshlog,stderr=sshlog)
            wait_for(lambda:(keys/'pid').is_file(),5,'loopback sshd')
            pane('ssh',shellquote('/usr/bin/ssh',*sshopts,'-p',port,f'{username}@127.0.0.1','printf synthetic-ssh'))
            payload=root/'payload'
            payload.write_text('synthetic SFTP payload\n')
            batch=root/'sftp.batch'
            batch.write_text(f'put {payload} {root}/remote-file\nget {root}/remote-file {root}/download\n')
            pane('sftp',shellquote('/usr/bin/sftp',*sshopts,'-P',port,'-b',batch,f'{username}@127.0.0.1')+
                 ' && '+shellquote('cmp',payload,root/'download'))
            repo=root/'git'
            (repo/'synthetic.txt').write_text('synthetic git signing\n')
            (keys/'allowed_signers').write_text('synthetic@example.invalid '+(keys/'sign.pub').read_text())
            git=['/usr/bin/git','-C',repo]
            pane('git-signing',' && '.join(map(lambda a:shellquote(*a),[
                git+['init','-q'],git+['add','synthetic.txt'],
                git+['-c','user.name=Synthetic','-c','user.email=synthetic@example.invalid',
                     '-c','gpg.format=ssh','-c',f'user.signingkey={keys}/sign','-c','core.hooksPath=/dev/null',
                     'commit','-S','-m','synthetic'],
                git+['-c','gpg.format=ssh','-c',f'gpg.ssh.allowedSignersFile={keys}/allowed_signers','verify-commit','HEAD']])))
            # A tiny static marker avoids copying the host loader, preload
            # configuration, and shared libraries into the synthetic rootfs.
            # The test is Linux x86-64 only; it performs write/exit syscalls.
            if os.uname().machine != 'x86_64':
                raise RuntimeError('static container fixture requires x86-64')
            fs=root/'rootfs'
            (fs/'bin').mkdir(); (fs/'etc').mkdir()
            (fs/'etc/passwd').write_text('root:x:0:0:root:/root:/bin/marker\n')
            (fs/'etc/group').write_text('root:x:0:\n')
            asm=root/'marker.s'
            asm.write_text('.section .rodata\nmsg: .ascii "synthetic-container"\n'
                           '.section .text\n.global _start\n_start:\n'
                           'mov $1, %eax\nmov $1, %edi\nlea msg(%rip), %rsi\n'
                           'mov $19, %edx\nsyscall\nmov $60, %eax\nxor %edi, %edi\nsyscall\n'
                           '.section .note.GNU-stack,"",@progbits\n')
            execute(['/usr/bin/as','-o',root/'marker.o',asm],env=env)
            execute(['/usr/bin/ld','-o',fs/'bin/marker',root/'marker.o'],env=env)
            podman=['/usr/bin/podman','--root',root/'podman-storage','--runroot',root/'podman-run',
                    '--storage-driver=vfs','--cgroup-manager=cgroupfs','--events-backend=file']
            pane('podman-cold',shellquote('/usr/bin/timeout','55',*podman,'info','--format','{{.Host.Security.Rootless}}'),60)
            pane('podman-container',shellquote('/usr/bin/timeout','55',*podman,'run','--rm','--network','none',
                  '--rootfs',fs,'/bin/marker'),60)
            pane('run0-availability','/usr/bin/run0 --version')
            # Privilege elevation is deliberately not attempted.
        finally:
            if sshd:
                sshd.terminate()
                try: sshd.wait(timeout=3)
                except subprocess.TimeoutExpired: sshd.kill(); sshd.wait()
            if window:
                try: cli('kill-session','promo')
                except (OSError,subprocess.SubprocessError): pass
                try: window.wait(timeout=4)
                except subprocess.TimeoutExpired: window.terminate(); window.wait(timeout=3)
                wait_for(lambda:not socket_pids(root),6,'disposable socket cleanup')
            log.close(); sshlog.close()
    return results

if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--binary',type=Path,required=True)
    p.add_argument('--display',type=Path,required=True)
    p.add_argument('--helper',type=Path)
    p.add_argument('--scratch',type=Path,required=True,help='secure user-owned directory under home')
    p.add_argument('--output',type=Path,required=True)
    a=p.parse_args()
    if not a.display.is_absolute() or not a.display.is_socket(): p.error('absolute Wayland socket required')
    results=run(a.binary.resolve(strict=True),a.display,a.helper.resolve(strict=True) if a.helper else None,a.scratch.resolve(strict=True))
    a.output.write_text(json.dumps(results,indent=2,sort_keys=True))
    print(json.dumps({k:v.get('exit_status') if isinstance(v,dict) else v for k,v in results.items()},indent=2))
