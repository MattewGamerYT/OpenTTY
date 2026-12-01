use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

use nix::fcntl::{FcntlArg, OFlag, fcntl};
use nix::libc;
use nix::pty::{Winsize, openpty};
use nix::sys::termios::{InputFlags, SetArg, tcgetattr, tcsetattr};

nix::ioctl_write_ptr_bad!(tiocswinsz, libc::TIOCSWINSZ, Winsize);

pub struct Pty {
    master: File,
    child: Child,
    write_buf: Vec<u8>,
    write_offset: usize,
    eof: bool,
}

impl Pty {
    pub fn spawn(shell: &str, cols: u16, rows: u16, pixel_w: u16, pixel_h: u16) -> io::Result<Self> {
        let winsize = Winsize {
            ws_row: rows.max(1),
            ws_col: cols.max(1),
            ws_xpixel: pixel_w,
            ws_ypixel: pixel_h,
        };

        let pty = openpty(Some(&winsize), None).map_err(io::Error::other)?;
        let master_fd: OwnedFd = pty.master;
        let slave_fd: OwnedFd = pty.slave;

        if let Ok(mut tio) = tcgetattr(&slave_fd) {
            tio.input_flags |= InputFlags::IUTF8;
            let _ = tcsetattr(&slave_fd, SetArg::TCSANOW, &tio);
        }

        // Set FD_CLOEXEC + O_NONBLOCK on master PTY so child processes never inherit master_fd
        // and the event loop never stalls.
        let master_flags = fcntl(master_fd.as_raw_fd(), FcntlArg::F_GETFL).map_err(io::Error::other)?;
        let nonblock = OFlag::from_bits_truncate(master_flags) | OFlag::O_NONBLOCK;
        fcntl(master_fd.as_raw_fd(), FcntlArg::F_SETFL(nonblock)).map_err(io::Error::other)?;

        let master_fd_flags =
            fcntl(master_fd.as_raw_fd(), FcntlArg::F_GETFD).map_err(io::Error::other)?;
        fcntl(
            master_fd.as_raw_fd(),
            FcntlArg::F_SETFD(
                nix::fcntl::FdFlag::from_bits_truncate(master_fd_flags)
                    | nix::fcntl::FdFlag::FD_CLOEXEC,
            ),
        )
        .map_err(io::Error::other)?;

        let slave_fd_flags =
            fcntl(slave_fd.as_raw_fd(), FcntlArg::F_GETFD).map_err(io::Error::other)?;
        fcntl(
            slave_fd.as_raw_fd(),
            FcntlArg::F_SETFD(
                nix::fcntl::FdFlag::from_bits_truncate(slave_fd_flags)
                    | nix::fcntl::FdFlag::FD_CLOEXEC,
            ),
        )
        .map_err(io::Error::other)?;

        let slave_stdin = slave_fd.try_clone()?;
        let slave_stdout = slave_fd.try_clone()?;
        let slave_stderr = slave_fd;

        let mut cmd = Command::new(shell);
        cmd.stdin(Stdio::from(slave_stdin))
            .stdout(Stdio::from(slave_stdout))
            .stderr(Stdio::from(slave_stderr))
            .env_remove("LINES")
            .env_remove("COLUMNS")
            .env_remove("TERMCAP")
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("TERM_PROGRAM", "OpenTTY")
            .env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"))
            // lets prompts and scripts adapt to the shell without guessing
            .env("OPENTTY_SHELL", crate::shell::classify(shell).name());

        // Safety: runs in the forked child immediately prior to execvp.
        unsafe {
            cmd.pre_exec(|| {
                // Unblock all signals (especially SIGWINCH) so child shells and TUI apps
                // never inherit a masked signal set from the GUI/Wayland process.
                let mut empty_set: libc::sigset_t = std::mem::zeroed();
                if libc::sigemptyset(&mut empty_set) == -1 {
                    return Err(io::Error::last_os_error());
                }
                if libc::sigprocmask(libc::SIG_SETMASK, &empty_set, std::ptr::null_mut()) == -1 {
                    return Err(io::Error::last_os_error());
                }

                // Restore default signal dispositions via sigaction.
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = libc::SIG_DFL;
                sa.sa_mask = empty_set;
                for sig in [
                    libc::SIGHUP,
                    libc::SIGINT,
                    libc::SIGQUIT,
                    libc::SIGPIPE,
                    libc::SIGALRM,
                    libc::SIGTERM,
                    libc::SIGCHLD,
                    libc::SIGCONT,
                    libc::SIGTSTP,
                    libc::SIGTTIN,
                    libc::SIGTTOU,
                    libc::SIGWINCH,
                ] {
                    libc::sigaction(sig, &sa, std::ptr::null_mut());
                }

                let pid = libc::setsid();
                if pid == -1 {
                    return Err(io::Error::last_os_error());
                }
                if libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY as libc::Ioctl, 0 as libc::c_int)
                    == -1
                {
                    return Err(io::Error::last_os_error());
                }
                if libc::tcsetpgrp(libc::STDIN_FILENO, pid) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let child = cmd.spawn()?;
        let master = File::from(master_fd);

        Ok(Self {
            master,
            child,
            write_buf: Vec::with_capacity(4096),
            write_offset: 0,
            eof: false,
        })
    }

    /// The program the user is interacting with (the shell, or whatever it is running).
    ///
    /// `tcgetpgrp` on the master is exact where the kernel supports it, but some environments
    /// answer ENOTTY, so fall back to following the newest child chain from our shell process.
    pub fn foreground_pid(&self) -> i32 {
        use std::os::fd::AsRawFd;
        // SAFETY: tcgetpgrp only reads state of an open terminal fd.
        let pg = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        if pg > 0 {
            return pg;
        }
        crate::shell::deepest_descendant(self.child.id() as i32)
    }

    /// Kind of shell at the prompt, if the foreground program is a shell.
    pub fn foreground_shell(&self) -> Option<crate::shell::ShellKind> {
        let name = crate::shell::foreground_program(self.foreground_pid())?;
        match crate::shell::classify(&name) {
            crate::shell::ShellKind::Other => None,
            kind => Some(kind),
        }
    }

    pub fn as_fd(&self) -> BorrowedFd<'_> {
        self.master.as_fd()
    }

    pub fn resize(&self, cols: u16, rows: u16, pixel_w: u16, pixel_h: u16) -> io::Result<()> {
        let ws = Winsize {
            ws_row: rows.max(1),
            ws_col: cols.max(1),
            ws_xpixel: pixel_w,
            ws_ypixel: pixel_h,
        };

        // Kernel updates tty->winsize and delivers SIGWINCH to the foreground process group.
        unsafe { tiocswinsz(self.master.as_raw_fd(), &ws) }
            .map(|_| ())
            .map_err(io::Error::other)
    }

    pub fn read_nonblocking(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.master.read(buf) {
            Ok(n) => Ok(n),
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => Ok(0),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => Ok(0),
            // Linux returns EIO on the master once every slave fd is closed (child exited): that is EOF.
            Err(err) if err.raw_os_error() == Some(libc::EIO) => {
                self.eof = true;
                Ok(0)
            }
            Err(err) => Err(err),
        }
    }

    /// True once the slave side has hung up and all buffered output was read.
    pub fn is_eof(&self) -> bool {
        self.eof
    }

    pub fn has_pending_writes(&self) -> bool {
        self.write_offset < self.write_buf.len()
    }

    /// Enqueues bytes for the PTY and flushes as much as possible without blocking.
    /// Remaining bytes are drained via POLLOUT in the main loop so large pastes never deadlock.
    pub fn queue_write(&mut self, data: &[u8]) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        self.write_buf.extend_from_slice(data);
        self.flush_writes()
    }

    pub fn flush_writes(&mut self) -> io::Result<()> {
        while self.write_offset < self.write_buf.len() {
            match self.master.write(&self.write_buf[self.write_offset..]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "failed to write to PTY master",
                    ));
                }
                Ok(n) => self.write_offset += n,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
        if self.write_offset >= self.write_buf.len() {
            self.write_buf.clear();
            self.write_offset = 0;
            if self.write_buf.capacity() > 64 * 1024 {
                self.write_buf.shrink_to(4096);
            }
        } else if self.write_offset > 32 * 1024 {
            self.write_buf.drain(..self.write_offset);
            self.write_offset = 0;
        }
        Ok(())
    }

    pub fn try_wait(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        self.child.try_wait()
    }
}

#[cfg(test)]
mod tests_audit {
    use super::*;
    use std::time::{Duration, Instant};

    fn read_all(p: &mut Pty, secs: u64) -> (Vec<u8>, Option<io::Error>) {
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            match p.read_nonblocking(&mut buf) {
                Ok(0) => std::thread::sleep(Duration::from_millis(10)),
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) => return (out, Some(e)),
            }
        }
        (out, None)
    }

    #[test]
    fn child_gets_opentty_shell_env_for_the_launched_shell() {
        for (shell, want) in [("/bin/sh", "posix"), ("/usr/bin/bash", "bash")] {
            if !std::path::Path::new(shell).exists() { continue; }
            let mut p = Pty::spawn(shell, 80, 24, 0, 0).expect("spawn");
            p.queue_write(b"echo SHELLKIND=$OPENTTY_SHELL=; exit\n").unwrap();
            let (out, _) = read_all(&mut p, 3);
            let s = String::from_utf8_lossy(&out);
            assert!(s.contains(&format!("SHELLKIND={want}=")), "{shell}: {s:?}");
        }
    }

    #[test]
    fn foreground_shell_tracks_a_nested_shell() {
        if !std::path::Path::new("/usr/bin/bash").exists() { return; }
        let mut p = Pty::spawn("/bin/sh", 80, 24, 0, 0).expect("spawn");
        let (_, _) = read_all(&mut p, 1);
        let first = p.foreground_shell();
        assert_eq!(first, Some(crate::shell::ShellKind::Posix), "launched /bin/sh");
        // start bash inside it and wait until it owns the terminal
        p.queue_write(b"exec bash --norc --noprofile\n").unwrap();
        let mut seen = None;
        for _ in 0..40 {
            let (_, _) = read_all(&mut p, 0);
            std::thread::sleep(Duration::from_millis(100));
            let _ = p.flush_writes();
            let (_, _) = read_all(&mut p, 0);
            if p.foreground_shell() == Some(crate::shell::ShellKind::Bash) { seen = p.foreground_shell(); break; }
        }
        assert_eq!(seen, Some(crate::shell::ShellKind::Bash), "foreground did not become bash");
        p.queue_write(b"exit\n").unwrap();
    }

    #[test]
    fn foreground_shell_is_none_when_a_non_shell_program_runs() {
        let mut p = Pty::spawn("/bin/sh", 80, 24, 0, 0).expect("spawn");
        let (_, _) = read_all(&mut p, 1);
        p.queue_write(b"sleep 5\n").unwrap();
        let mut saw_none = false;
        for _ in 0..30 {
            let _ = p.flush_writes();
            std::thread::sleep(Duration::from_millis(100));
            let (_, _) = read_all(&mut p, 0);
            if p.foreground_shell().is_none() { saw_none = true; break; }
        }
        assert!(saw_none, "a running `sleep` must not be reported as a shell");
        p.queue_write(b"\x03exit\n").unwrap();
    }

    #[test]
    fn spawn_echo_and_exit_eio_is_reported_as_error() {
        let mut p = Pty::spawn("/bin/sh", 80, 24, 0, 0).expect("spawn");
        p.queue_write(b"echo hello_opentty; exit\n").unwrap();
        let (out, err) = read_all(&mut p, 3);
        let s = String::from_utf8_lossy(&out);
        assert!(s.contains("hello_opentty"), "output lost: {s:?}");
        eprintln!("terminal read error after exit: {err:?}");
        // main.rs uses `drain_pty(...)?` -> an EIO here aborts main() with Err
        assert!(err.is_none(), "read_nonblocking surfaces EIO after child exit: {err:?}");
        assert!(p.is_eof(), "EOF should be flagged after child exit");
    }

    #[test]
    fn winsize_propagates() {
        let mut p = Pty::spawn("/bin/sh", 100, 40, 0, 0).expect("spawn");
        p.queue_write(b"stty size; exit\n").unwrap();
        let (out, _) = read_all(&mut p, 3);
        assert!(String::from_utf8_lossy(&out).contains("40 100"));
    }
}

