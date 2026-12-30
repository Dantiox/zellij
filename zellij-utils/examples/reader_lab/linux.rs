use anyhow::{anyhow, bail, ensure, Context, Result};
use prost::Message;
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use zellij_utils::client_server_contract::client_server_contract::ServerToClientMsg as Envelope;
use zellij_utils::ipc::{isolated_reader::IsolatedReader, IpcReceiveError, ServerToClientMsg};
use zellij_utils::structured_render::{decode, FrameBuilder, WireCell};

#[path = "../../src/ipc/framing.rs"]
mod framing;
#[path = "../../../zellij-terminal/src/window/ipc_filter.rs"]
mod ipc_filter;

const MAX_REPLY: usize = zellij_utils::ipc::isolated_reader::MAX_RENDER;
const SAMPLES: usize = 360;

fn render(wire: Envelope) -> Result<Vec<u8>> {
    let msg = ServerToClientMsg::try_from(wire).map_err(|_| anyhow!("bad envelope"))?;
    let ServerToClientMsg::RenderFrame { frame } = msg else {
        bail!("expected a render frame");
    };
    ensure!(
        !frame.is_empty() && frame.len() <= MAX_REPLY,
        "invalid frame size"
    );
    Ok(frame)
}

// The thread keeps the production reader as a baseline.
fn parse(mut input: impl BufRead, mut deliver: impl FnMut(Vec<u8>) -> Result<()>) -> Result<()> {
    ipc_filter::install()?;
    while !input.fill_buf()?.is_empty() {
        let wire: Envelope =
            framing::read_protobuf_message(&mut input).map_err(|e| anyhow!("{e}"))?;
        deliver(render(wire)?)?;
    }
    Ok(())
}

// The synthetic RenderFrame envelope has one nested bytes field. Only
// acknowledge a suffix after checking it against the actual decoded bytes.
fn read_suffix(mut input: impl Read, scratch: &mut [u8]) -> Result<u32> {
    let mut prefix = [0; 4];
    input.read_exact(&mut prefix)?;
    let len = u32::from_le_bytes(prefix) as usize;
    let body = scratch.get_mut(..len).context("oversize envelope")?;
    input.read_exact(body)?;
    let frame = render(Envelope::decode(&*body)?)?;
    ensure!(body.ends_with(&frame), "frame is not a suffix");
    Ok(u32::try_from(frame.len())?)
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
    ipc_filter::install()?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    // Two tags and two lengths for the fixture fit in 16 bytes.
    let mut scratch = vec![0; MAX_REPLY + 16];
    while !input.fill_buf()?.is_empty() {
        let len = read_suffix(&mut input, &mut scratch)?;
        output.write_all(&len.to_le_bytes())?;
        output.flush()?;
    }
    Ok(())
}

struct Process {
    child: Child,
    output: ChildStdout,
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
        Reader::Process(Process { child, output })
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

fn reply(mut stream: impl Read, wire: &[u8]) -> Result<&[u8]> {
    let mut bytes = [0; 4];
    stream.read_exact(&mut bytes)?;
    let len = u32::from_le_bytes(bytes) as usize;
    ensure!((1..=MAX_REPLY).contains(&len), "invalid response length");
    let body = wire.get(4..).context("missing envelope length")?;
    let offset = body.len().checked_sub(len).context("short envelope")?;
    Ok(&body[offset..])
}

impl Reader {
    fn receive(&mut self, wire: &[u8], expected: &[u8]) -> Result<()> {
        let owned;
        let frame = match self {
            Self::Thread(rx, _) => {
                owned = rx.recv_timeout(Duration::from_secs(3))?;
                owned.as_slice()
            },
            Self::Process(p) => reply(&mut p.output, wire)?,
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
    let (wire, frame) = fixture(56)?;
    let mut scratch = vec![0; MAX_REPLY + 16];
    let len = read_suffix(&wire[..], &mut scratch)?.to_le_bytes();
    ensure!(reply(&len[..], &wire)? == frame);
    ensure!(reply(&len[..3], &wire).is_err());
    ensure!(reply(&len[..], &wire[..20]).is_err());
    ensure!(reply(&[0; 4][..], &wire).is_err());
    let oversize = (MAX_REPLY as u32 + 1).to_le_bytes();
    ensure!(reply(&oversize[..], &scratch).is_err());
    ensure!(read_suffix(&wire[..wire.len() - 1], &mut scratch).is_err());
    ensure!(read_suffix(&wire[..], &mut scratch[..20]).is_err());
    // A valid but unsupported layout with a trailing unknown protobuf field.
    let mut trailing = wire.clone();
    trailing.extend_from_slice(&[0xf8, 0x07, 0x00]);
    let size = u32::try_from(trailing.len() - 4)?;
    trailing[..4].copy_from_slice(&size.to_le_bytes());
    ensure!(render(Envelope::decode(&trailing[4..])?)? == frame);
    ensure!(read_suffix(&trailing[..], &mut scratch).is_err());
    let (mut link, mut healthy) = launch(true)?;
    let (mut other, mut doomed) = launch(true)?;
    for (input, reader) in [(&mut link, &mut healthy), (&mut other, &mut doomed)] {
        input.write_all(&wire)?;
        reader.receive(&wire, &frame)?;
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
    healthy.receive(&wire, &frame)?;
    drop(link);
    healthy.finish()?;
    mixed_stream_check()?;
    println!("helper checks passed");
    Ok(())
}

// End-to-end receive-side framing using the actual generated server messages.
// The normal check is externally time-bounded; the GUI fixture separately
// exercises a nonblocking, deadline-bound exchange.
fn mixed_stream_check() -> Result<()> {
    fn message(wire: &mut Vec<u8>, msg: ServerToClientMsg) -> Result<()> {
        framing::write_protobuf_message(wire, &Envelope::from(msg))?;
        Ok(())
    }
    fn exchange(
        input: &mut io::PipeWriter,
        reader: &mut Reader,
        body: &[u8],
    ) -> std::result::Result<u32, IpcReceiveError> {
        let Reader::Process(p) = reader else {
            return Err(IpcReceiveError::Disconnected);
        };
        let mut reply = [0; 4];
        input
            .write_all(&(body.len() as u32).to_le_bytes())
            .and_then(|_| input.write_all(body))
            .and_then(|_| p.output.read_exact(&mut reply))
            .map_err(|_| IpcReceiveError::Disconnected)?;
        Ok(u32::from_le_bytes(reply))
    }
    let (_, first) = fixture(1)?;
    let (_, next) = fixture(2)?;
    let mut wire = Vec::new();
    let messages = [
        ServerToClientMsg::Connected,
        ServerToClientMsg::RenderFrame { frame: first },
        ServerToClientMsg::QueryTerminalSize,
        ServerToClientMsg::RenderFrame { frame: next },
        ServerToClientMsg::RenamedSession {
            name: "synthetic".into(),
        },
    ];
    for msg in messages.iter().cloned() {
        message(&mut wire, msg)?;
    }
    let (mut link, mut healthy) = launch(true)?;
    let (mut other, mut doomed) = launch(true)?;
    let mut a = IsolatedReader::new(BufReader::new(io::Cursor::new(wire.clone())));
    let mut b = IsolatedReader::new(BufReader::new(io::Cursor::new(wire)));
    for expected in &messages[..3] {
        let mut count = 0;
        ensure!(
            a.receive(|body| {
                count += 1;
                exchange(&mut link, &mut healthy, body)
            })
            .as_ref()
                == Ok(expected)
        );
        ensure!(
            b.receive(|body| {
                count += 1;
                exchange(&mut other, &mut doomed, body)
            })
            .as_ref()
                == Ok(expected)
        );
        ensure!(
            count
                == if matches!(expected, ServerToClientMsg::RenderFrame { .. }) {
                    2
                } else {
                    0
                }
        );
    }
    let Reader::Process(p) = &mut doomed else {
        bail!("expected a helper");
    };
    p.child.kill()?;
    ensure!(!p.child.wait()?.success());
    ensure!(
        b.receive(|body| exchange(&mut other, &mut doomed, body))
            == Err(IpcReceiveError::Disconnected)
    );
    ensure!(b.receive(|_| panic!("failed stream reused")) == Err(IpcReceiveError::Disconnected));
    drop(other);
    drop(doomed);
    ensure!(
        a.receive(|body| exchange(&mut link, &mut healthy, body))
            .as_ref()
            == Ok(&messages[3])
    );
    ensure!(a.receive(|_| panic!("control reached helper")).as_ref() == Ok(&messages[4]));
    drop(link);
    healthy.finish()?;
    println!("mixed framed-stream checks passed");
    Ok(())
}

// wp_presentation advertises its clock. The optional probe requires this
// exact clock so it can compare timestamps across two separate processes.
fn monotonic_ns() -> io::Result<u64> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: time is a live, aligned writable timespec for the entire call.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64)
}

pub fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (mode, hz, markers) = match args.as_slice() {
        [cmd] if cmd == "helper" => return helper(),
        [cmd] if cmd == "check" => return check(),
        [mode, hz] => (mode, hz, false),
        [mode, hz, flag] if flag == "--markers" => (mode, hz, true),
        _ => bail!("usage: reader_lab check | (thread|process) (60|120) [--markers]"),
    };
    ensure!(
        matches!(mode.as_str(), "thread" | "process"),
        "unknown reader"
    );
    ensure!(
        !markers || !io::stdout().is_terminal(),
        "redirect binary markers to a pipe"
    );
    let hz = hz.parse::<u32>()?;
    ensure!(matches!(hz, 60 | 120));
    let small = fixture(1)?;
    let full = fixture(56)?;
    let (mut input, mut reader) = launch(mode == "process")?;
    let mut times = Vec::with_capacity(SAMPLES);
    let mut missed = 0;
    let schedule = Instant::now();
    for i in 0..20 + SAMPLES {
        let (wire, expected) = if i % 10 == 0 { &full } else { &small };
        let sent = if markers { monotonic_ns()? } else { 0 };
        let start = Instant::now();
        input.write_all(wire)?;
        reader.receive(wire, expected)?;
        let elapsed = start.elapsed();
        let period = Duration::from_secs_f64(1.0 / f64::from(hz));
        if i >= 20 {
            times.push(elapsed.as_nanos());
            missed += usize::from(elapsed >= period);
        }
        if markers {
            let mut out = io::stdout().lock();
            out.write_all(&sent.to_le_bytes())?;
            out.flush()?;
            let next = Duration::from_secs_f64((i + 1) as f64 / f64::from(hz));
            thread::sleep(next.saturating_sub(schedule.elapsed()));
        } else {
            thread::sleep(period.saturating_sub(elapsed));
        }
    }
    drop(input);
    reader.finish()?;
    if markers {
        return Ok(());
    }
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
