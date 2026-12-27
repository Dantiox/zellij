use anyhow::{anyhow, bail, ensure, Context, Result};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use zellij_utils::client_server_contract::client_server_contract::ServerToClientMsg as Envelope;
use zellij_utils::ipc::{IpcReceiveError, ServerToClientMsg};
use zellij_utils::structured_render::{decode, FrameBuilder, WireCell};

#[path = "../../src/ipc/framing.rs"]
mod framing;
#[path = "../../../zellij-terminal/src/window/ipc_filter.rs"]
mod ipc_filter;

const MAX_REPLY: usize = 256 * 1024;
const SAMPLES: usize = 360;

// Same protobuf reader, conversion and seccomp policy on both paths. This
// experiment accepts only synthetic render envelopes, never a session socket.
fn parse(mut input: impl BufRead, mut deliver: impl FnMut(Vec<u8>) -> Result<()>) -> Result<()> {
    ipc_filter::install()?;
    while !input.fill_buf()?.is_empty() {
        let wire: Envelope =
            framing::read_protobuf_message(&mut input).map_err(|e| anyhow!("{e}"))?;
        let msg = ServerToClientMsg::try_from(wire).map_err(|_| anyhow!("bad envelope"))?;
        let ServerToClientMsg::RenderFrame { frame } = msg else {
            bail!("expected a render frame");
        };
        ensure!(frame.len() <= MAX_REPLY, "fixture too large");
        deliver(frame)?;
    }
    Ok(())
}

fn helper() -> Result<()> {
    // stdin, stdout, /dev/null and the temporary directory iterator itself.
    ensure!(
        std::fs::read_dir("/proc/self/fd")?.count() == 4,
        "extra descriptor"
    );
    ensure!(
        std::env::vars_os().next().is_none(),
        "unexpected environment"
    );
    for fd in ["0", "1"] {
        let target = std::fs::read_link(format!("/proc/self/fd/{fd}"))?;
        ensure!(
            target.as_os_str().as_encoded_bytes().starts_with(b"pipe:["),
            "expected pipe"
        );
    }
    ensure!(std::fs::read_link("/proc/self/fd/2")? == std::path::Path::new("/dev/null"));
    let mut output = io::stdout().lock();
    parse(io::stdin().lock(), |frame| {
        output.write_all(&u32::try_from(frame.len())?.to_le_bytes())?;
        output.write_all(&frame)?;
        output.flush()?;
        Ok(())
    })
}

struct Process {
    child: Child,
    output: ChildStdout,
    buffer: Vec<u8>,
}

impl Drop for Process {
    fn drop(&mut self) {
        // Also reap the child on validation failure or an interrupted trial.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum Reader {
    Thread(Receiver<Vec<u8>>, JoinHandle<Result<()>>),
    Process(Process),
}

fn launch(isolate: bool) -> Result<(io::PipeWriter, Reader)> {
    let (source, input) = io::pipe()?;
    let reader = if isolate {
        let mut command = Command::new("/proc/self/exe");
        command
            .arg("helper")
            .env_clear()
            .current_dir("/")
            .stdin(source)
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // SAFETY: In the forked child use only a raw syscall with integer
        // arguments and capture errno on failure. CLOEXEC keeps Rust's spawn
        // error pipe usable until exec and leaves the parent's table alone.
        unsafe {
            command.pre_exec(|| {
                if libc::syscall(
                    libc::SYS_close_range,
                    3u32,
                    u32::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                ) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        let output = child.stdout.take().context("missing pipe")?;
        Reader::Process(Process {
            child,
            output,
            buffer: Vec::new(),
        })
    } else {
        let (tx, rx) = sync_channel(1);
        let join = thread::Builder::new().spawn(move || {
            parse(BufReader::new(source), |frame| {
                tx.send(frame).map_err(|_| anyhow!("reader closed"))
            })
        })?;
        Reader::Thread(rx, join)
    };
    Ok((input, reader))
}

fn reply(mut stream: impl Read, expected: usize, buffer: &mut Vec<u8>) -> Result<()> {
    let mut bytes = [0; 4];
    stream.read_exact(&mut bytes)?;
    let len = u32::from_le_bytes(bytes) as usize;
    ensure!(
        len == expected && len <= MAX_REPLY,
        "invalid response length"
    );
    buffer.resize(len, 0);
    stream.read_exact(buffer)?;
    Ok(())
}

impl Reader {
    fn receive(&mut self, expected: &[u8]) -> Result<()> {
        let owned;
        let frame = match self {
            Self::Thread(rx, _) => {
                owned = rx.recv_timeout(Duration::from_secs(3))?;
                owned.as_slice()
            },
            Self::Process(p) => {
                reply(&mut p.output, expected.len(), &mut p.buffer)?;
                p.buffer.as_slice()
            },
        };
        // Byte equality is an oracle available only for synthetic fixtures.
        ensure!(frame == expected, "different frame");
        let view = decode(frame).map_err(|_| anyhow!("invalid structured frame"))?;
        ensure!(view.header().cols == 180 && view.header().rows == 56);
        Ok(())
    }

    fn finish(self) -> Result<()> {
        match self {
            Self::Thread(_, thread) => thread.join().map_err(|_| anyhow!("reader panic"))??,
            Self::Process(mut p) => ensure!(p.child.wait()?.success(), "helper failed"),
        }
        Ok(())
    }
}

fn fixture(rows: u16) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut builder = FrameBuilder::new(180, 56, u64::from(rows));
    let cells = [WireCell {
        ch: u32::from('x'),
        ..WireCell::BLANK
    }; 180];
    for y in 0..rows {
        builder.push_row(y, 0, &cells);
    }
    let frame = builder.finish();
    let msg = Envelope::from(ServerToClientMsg::RenderFrame {
        frame: frame.clone(),
    });
    let mut wire = Vec::new();
    framing::write_protobuf_message(&mut wire, &msg)?;
    Ok((wire, frame))
}

fn check() -> Result<()> {
    let mut buffer = Vec::new();
    let oversize = (MAX_REPLY as u32 + 1).to_le_bytes();
    ensure!(reply(&oversize[..], MAX_REPLY + 1, &mut buffer).is_err());
    ensure!(reply(&[1, 0, 0, 0][..], 2, &mut buffer).is_err());
    ensure!(buffer.capacity() == 0);
    ensure!(reply(&[2, 0, 0, 0, 0][..], 2, &mut buffer).is_err());
    let (wire, frame) = fixture(56)?;
    let (mut link, mut healthy) = launch(true)?;
    let (mut other, mut doomed) = launch(true)?;
    for (input, reader) in [(&mut link, &mut healthy), (&mut other, &mut doomed)] {
        input.write_all(&wire)?;
        reader.receive(&frame)?;
        let Reader::Process(p) = reader else {
            bail!("expected a helper");
        };
        let status = std::fs::read_to_string(format!("/proc/{}/status", p.child.id()))?;
        for field in ["NoNewPrivs:\t1", "Seccomp:\t2", "CapEff:\t0000000000000000"] {
            ensure!(status.lines().any(|line| line == field), "missing {field}");
        }
    }
    let Reader::Process(p) = &mut doomed else {
        bail!("expected a helper");
    };
    p.child.kill()?;
    ensure!(!p.child.wait()?.success());
    let mut byte = [0];
    ensure!(p.output.read(&mut byte)? == 0);
    drop(other);
    link.write_all(&wire)?;
    healthy.receive(&frame)?;
    drop(link);
    healthy.finish()?;
    println!("helper checks passed");
    Ok(())
}

pub fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (mode, hz) = match args.as_slice() {
        [cmd] if cmd == "helper" => return helper(),
        [cmd] if cmd == "check" => return check(),
        [mode, hz] if matches!(mode.as_str(), "thread" | "process") => (mode, hz.parse::<u32>()?),
        _ => bail!("usage: reader_lab check | (thread|process) (60|120)"),
    };
    ensure!(matches!(hz, 60 | 120));
    let small = fixture(1)?;
    let full = fixture(56)?;
    let (mut input, mut reader) = launch(mode == "process")?;
    let mut times = Vec::with_capacity(SAMPLES);
    let mut missed = 0;
    for i in 0..20 + SAMPLES {
        let (wire, expected) = if i % 10 == 0 { &full } else { &small };
        let start = Instant::now();
        input.write_all(wire)?;
        reader.receive(expected)?;
        let elapsed = start.elapsed();
        let period = Duration::from_secs_f64(1.0 / f64::from(hz));
        if i >= 20 {
            times.push(elapsed.as_nanos());
            missed += usize::from(elapsed >= period);
        }
        thread::sleep(period.saturating_sub(elapsed));
    }
    drop(input);
    reader.finish()?;
    times.sort_unstable();
    let us = |p: usize| times[(SAMPLES * p).div_ceil(100) - 1] as f64 / 1000.0;
    println!(
        "{mode} {hz}Hz p50={:.1} p95={:.1} p99={:.1} us over_budget={missed}/{SAMPLES}",
        us(50),
        us(95),
        us(99)
    );
    Ok(())
}
