//! Deadline-bound render helper transport. The helper has no session descriptors.
//! Keep this module off the default reader path.
use anyhow::{bail, ensure, Result};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

pub(crate) const MAX_BODY: usize = zellij_utils::ipc::isolated_reader::MAX_RENDER + 16;
pub(crate) const WAIT: Duration = Duration::from_secs(3);

fn nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: fd belongs to a live pipe; fcntl does not change ownership.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn wait_for(fd: RawFd, events: i16, deadline: Instant) -> io::Result<()> {
    loop {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            return Err(io::ErrorKind::TimedOut.into());
        };
        let mut pfd = libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        // Round up to milliseconds so a short remaining deadline does not busy-loop.
        let ms = left.as_millis().saturating_add(1).min(i32::MAX as u128) as i32;
        // SAFETY: pfd is a valid mutable pollfd for the duration of this call.
        let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
        if rc > 0 {
            // Let read/write report EOF or EPIPE on HUP; never spin on an invalid fd.
            if pfd.revents & libc::POLLNVAL != 0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            return Ok(());
        }
        if rc == 0 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

pub(crate) struct Broker {
    pub(crate) child: Child,
    input: ChildStdin,
    output: ChildStdout,
}

impl Broker {
    pub(crate) fn launch(lab: &Path) -> Result<Self> {
        ensure!(lab.is_absolute(), "use an absolute reader_lab path");
        let mut command = Command::new(lab);
        command
            .arg("helper")
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // The helper must die even if its owning coordinator/window is killed.
        // Linux ties PDEATHSIG to the creating thread; live launch therefore
        // happens inside the coordinator that stays alive until its child is reaped.
        // SAFETY: only async-signal-safe raw syscalls and errno checks occur here.
        let parent = std::process::id() as libc::pid_t;
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) < 0
                    || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(io::Error::from_raw_os_error(libc::ESRCH));
                }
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
        let input = child.stdin.take().expect("requested child stdin");
        let output = child.stdout.take().expect("requested child stdout");
        let broker = Self {
            child,
            input,
            output,
        };
        nonblocking(broker.input.as_raw_fd())?;
        nonblocking(broker.output.as_raw_fd())?;
        Ok(broker)
    }

    pub(crate) fn exchange(&mut self, body: &[u8]) -> Result<u32> {
        ensure!(
            (1..=MAX_BODY).contains(&body.len()),
            "request out of bounds"
        );
        let deadline = Instant::now() + WAIT;
        let prefix = (body.len() as u32).to_le_bytes();
        for mut remaining in [prefix.as_slice(), body] {
            while !remaining.is_empty() {
                wait_for(self.input.as_raw_fd(), libc::POLLOUT, deadline)?;
                match self.input.write(remaining) {
                    Ok(0) => bail!("helper pipe closed"),
                    Ok(n) => remaining = &remaining[n..],
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) => {},
                    Err(e) => return Err(e.into()),
                }
            }
        }
        let mut reply = [0; 4];
        let mut used = 0;
        while used < reply.len() {
            wait_for(self.output.as_raw_fd(), libc::POLLIN, deadline)?;
            match self.output.read(&mut reply[used..]) {
                Ok(0) => bail!("helper closed the response pipe"),
                Ok(n) => used += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {},
                Err(e) => return Err(e.into()),
            }
        }
        Ok(u32::from_le_bytes(reply))
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// The socket reader remains in its existing sandbox. Only this unrestricted
// coordinator owns the child or may signal/reap it. A synchronous handoff
// keeps at most one bounded extra copy and no accumulating frame queue.
#[cfg(feature = "experimental-reader-broker")]
mod live {
    use super::*;
    use crate::session::connection::MessageSource;
    use std::sync::mpsc::{self, SyncSender};
    use std::thread;
    use zellij_utils::ipc::{
        isolated_reader::IsolatedReader, IpcReceiveError, IpcReceiverWithContext, ServerToClientMsg,
    };

    type Reply = std::result::Result<u32, IpcReceiveError>;

    struct Job {
        body: Vec<u8>,
        reply: SyncSender<Reply>,
    }

    struct Source<R> {
        reader: IsolatedReader<R>,
        coordinator: Option<SyncSender<Job>>,
        diagnostic: bool,
    }

    impl<R: Read + Send> MessageSource for Source<R> {
        fn recv_msg(&mut self) -> std::result::Result<ServerToClientMsg, IpcReceiveError> {
            let Some(coordinator) = self.coordinator.as_ref() else {
                return Err(IpcReceiveError::Disconnected);
            };
            let result = self.reader.receive_diagnosed(|body| {
                if !(1..=MAX_BODY).contains(&body.len()) {
                    return Err(IpcReceiveError::Disconnected);
                }
                let (reply, result) = mpsc::sync_channel(1);
                let job = Job {
                    body: body.to_vec(),
                    reply,
                };
                // No prior frame can be outstanding, so a full channel is a
                // lifecycle error rather than something to wait indefinitely on.
                coordinator
                    .try_send(job)
                    .map_err(|_| IpcReceiveError::Disconnected)?;
                // The coordinator owns the shorter absolute pipe deadline and
                // kills/reaps on error. This bounds the filtered caller too.
                result
                    .recv_timeout(WAIT + Duration::from_millis(250))
                    .map_err(|_| IpcReceiveError::Disconnected)?
            });
            if let Err(reason) = result.as_ref() {
                if self.diagnostic {
                    eprintln!("R6_READER_FAILURE {reason:?}");
                }
                // Close the queue on the very first error. No fallback or reuse.
                self.coordinator.take();
            }
            result.map_err(|_| IpcReceiveError::Disconnected)
        }
    }

    pub(super) fn source(
        receiver: IpcReceiverWithContext<ServerToClientMsg>,
        lab: &Path,
    ) -> Result<Box<dyn MessageSource>> {
        let lab = lab.to_path_buf();
        let diagnostic = std::env::var_os("ZELLIJ_EXPERIMENTAL_READER_DIAGNOSTIC").as_deref()
            == Some(std::ffi::OsStr::new("1"));
        let (ready, launched) = mpsc::sync_channel(1);
        let (submit, jobs) = mpsc::sync_channel::<Job>(1);
        thread::Builder::new()
            .name("zellij-render-broker".into())
            .spawn(move || {
                let mut broker = match Broker::launch(&lab) {
                    Ok(broker) => {
                        if ready.send(Ok(())).is_err() {
                            return;
                        }
                        broker
                    },
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    },
                };
                while let Ok(job) = jobs.recv() {
                    match broker.exchange(&job.body) {
                        Ok(reply) => {
                            if job.reply.send(Ok(reply)).is_err() {
                                break;
                            }
                        },
                        Err(error) => {
                            log::warn!("experimental render helper stopped: {error:#}");
                            if diagnostic {
                                eprintln!("R6_HELPER_FAILURE {error:#}");
                            }
                            // Reap the failed helper before notifying a waiting reader.
                            drop(broker);
                            let _ = job.reply.send(Err(IpcReceiveError::Disconnected));
                            return;
                        },
                    }
                }
                // Normal channel closure drops this window's helper here, never
                // on the restricted reader thread and never touching another child.
            })?;
        launched
            .recv_timeout(WAIT)
            .map_err(|error| anyhow::anyhow!("helper launch failed: {error}"))??;
        Ok(Box::new(Source {
            reader: receiver.into_isolated_reader(),
            coordinator: Some(submit),
            diagnostic,
        }))
    }
}

#[cfg(feature = "experimental-reader-broker")]
pub(crate) fn source(
    receiver: zellij_utils::ipc::IpcReceiverWithContext<zellij_utils::ipc::ServerToClientMsg>,
) -> Result<Box<dyn crate::session::connection::MessageSource>> {
    // Only an explicit local process setting in an experimental build opts in.
    // It is not a server message, session option, or remotely supplied path.
    match std::env::var_os("ZELLIJ_EXPERIMENTAL_READER_LAB") {
        Some(lab) => live::source(receiver, Path::new(&lab)),
        None => Ok(Box::new(receiver)),
    }
}
