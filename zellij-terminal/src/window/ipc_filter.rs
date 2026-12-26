// Linux only. The UI, server launcher, and shells must not inherit this filter.
// This is defence in depth for the dedicated reader, not a process boundary.
use std::ffi::{c_char, c_int, c_uint, c_void};
use std::io;
use std::ptr::{self, NonNull};

#[link(name = "libseccomp.so.2", kind = "dylib", modifiers = "+verbatim")]
unsafe extern "C" {
    fn seccomp_init(action: u32) -> *mut c_void;
    fn seccomp_release(ctx: *mut c_void);
    fn seccomp_rule_add_array(
        ctx: *mut c_void,
        action: u32,
        syscall: c_int,
        count: c_uint,
        args: *const c_void,
    ) -> c_int;
    fn seccomp_load(ctx: *mut c_void) -> c_int;
    fn seccomp_syscall_resolve_name(name: *const c_char) -> c_int;
}

struct Filter(NonNull<c_void>);

impl Drop for Filter {
    fn drop(&mut self) {
        // SAFETY: The filter owns this initialized context and releases it exactly once.
        unsafe { seccomp_release(self.0.as_ptr()) }
    }
}

fn checked(rc: c_int) -> io::Result<()> {
    if rc < 0 {
        Err(io::Error::from_raw_os_error(-rc))
    } else {
        Ok(())
    }
}

pub(super) fn install() -> io::Result<()> {
    const ALLOW: u32 = 0x7fff_0000;
    // SCMP_ACT_ERRNO(EPERM)
    const DENY: u32 = 0x0005_0001;
    // SAFETY: DENY is a valid action. No pointers are passed to the constructor.
    let raw = unsafe { seccomp_init(DENY) };
    let ctx = Filter(NonNull::new(raw).ok_or(io::ErrorKind::OutOfMemory)?);
    // Existing IPC, event-loop wakeups, Wayland clipboard pipes, libc and allocator.
    // No path opens, fresh connections, exec, task creation, or namespace operations.
    for name in [
        c"read",
        c"write",
        c"readv",
        c"writev",
        c"close",
        c"fcntl",
        c"recvmsg",
        c"sendmsg",
        c"recvfrom",
        c"sendto",
        c"shutdown",
        c"getsockopt",
        c"setsockopt",
        c"getsockname",
        c"getpeername",
        c"poll",
        c"ppoll",
        c"pselect6",
        c"epoll_wait",
        c"epoll_pwait",
        c"epoll_ctl",
        c"epoll_create1",
        c"eventfd2",
        c"pipe2",
        c"fstat",
        c"lseek",
        c"dup",
        c"dup3",
        c"futex",
        c"sched_yield",
        c"clock_gettime",
        c"clock_nanosleep",
        c"nanosleep",
        c"gettimeofday",
        c"mmap",
        c"munmap",
        c"mremap",
        c"madvise",
        c"mprotect",
        c"brk",
        c"getpid",
        c"gettid",
        c"getuid",
        c"geteuid",
        c"getrandom",
        c"sigaltstack",
        c"rt_sigaction",
        c"rt_sigprocmask",
        c"rt_sigreturn",
        c"restart_syscall",
        c"exit",
        c"exit_group",
    ] {
        // SAFETY: name is NUL terminated and lives through the call.
        let number = unsafe { seccomp_syscall_resolve_name(name.as_ptr()) };
        if number < 0 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{name:?}"),
            ));
        }
        // SAFETY: ctx is live. Zero comparisons means the null array is not read.
        checked(unsafe { seccomp_rule_add_array(ctx.0.as_ptr(), ALLOW, number, 0, ptr::null()) })?;
    }
    // SAFETY: ctx is live. libseccomp defaults to NNP on, thread sync off.
    checked(unsafe { seccomp_load(ctx.0.as_ptr()) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    #[test]
    fn reader_keeps_its_channel_only() -> io::Result<()> {
        let (mut reader, mut peer) = UnixStream::pair()?;
        peer.write_all(b"ok")?;
        let worker = std::thread::spawn(move || -> io::Result<()> {
            install()?;
            let mut data = [0; 2];
            reader.read_exact(&mut data)?;
            assert_eq!(&data, b"ok");
            assert_eq!(
                std::fs::File::open("/dev/null").unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
            assert_eq!(
                std::net::UdpSocket::bind("127.0.0.1:0").unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
            reader.write_all(&data)
        });
        worker
            .join()
            .map_err(|_| io::Error::other("reader failed"))??;
        let mut data = [0; 2];
        peer.read_exact(&mut data)?;
        assert_eq!(&data, b"ok");
        std::fs::File::open("/dev/null")?;
        Ok(())
    }
}
