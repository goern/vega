//! Terminal presentation for bd's human-readable issue commands.

use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, ExitCode, ExitStatus};

use regex::bytes::Regex;

pub fn enabled(args: &[String]) -> bool {
    if !io::stdout().is_terminal() {
        return false;
    }
    let mut verb = None;
    let mut leading = args.iter().take_while(|arg| *arg != "--");
    while let Some(arg) = leading.next() {
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), false), |(f, _)| (f, true));
        match flag {
            "--json" | "--help" | "-h" | "--watch" | "-w" | "--editor" | "--stdin" => return false,
            _ if super::VALUE_FLAGS.contains(&flag) && !inline => {
                leading.next();
            }
            _ if !flag.starts_with('-') && verb.is_none() => verb = Some(flag),
            _ => {}
        }
    }
    matches!(
        verb,
        Some(
            "list"
                | "show"
                | "ready"
                | "blocked"
                | "children"
                | "search"
                | "query"
                | "dep"
                | "graph"
                | "create"
                | "q"
                | "update"
                | "close"
                | "reopen"
                | "stale"
        )
    )
}

/// Give bd a terminal on stdout so its normal color, width detection, and
/// pager selection still work. Input and diagnostics keep their original fds.
fn output_pty() -> Option<(File, File)> {
    let mut size = std::mem::MaybeUninit::<libc::winsize>::zeroed();
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: valid out-pointers and a fully initialized winsize (zero if ioctl fails).
    unsafe {
        libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, size.as_mut_ptr());
        if libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            size.as_mut_ptr(),
        ) != 0
        {
            return None;
        }
        let master = File::from_raw_fd(master);
        let slave = File::from_raw_fd(slave);
        let mut term = std::mem::MaybeUninit::<libc::termios>::uninit();
        if libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) == -1
            || libc::fcntl(slave.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) == -1
            || libc::tcgetattr(slave.as_raw_fd(), term.as_mut_ptr()) == -1
        {
            return None;
        }
        let mut term = term.assume_init();
        // The caller's actual stdout handles newline conversion.
        term.c_oflag &= !libc::OPOST;
        if libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &term) == -1 {
            return None;
        }
        Some((master, slave))
    }
}

pub fn run(me: &Path) -> Option<ExitCode> {
    let real = vega_shim::resolve_real("bd", Some("BD_REAL"), Some(me))?;
    let (mut master, slave) = output_pty()?;
    let mut args = std::env::args_os();
    let mut cmd = Command::new(real);
    cmd.arg0(args.next()?)
        .args(args)
        .stdout(slave.try_clone().ok()?);
    let mut child = cmd.spawn().ok()?;
    drop(cmd);

    // macOS can discard unread output when the last slave fd closes.
    let status = relay(&mut master, &mut io::stdout().lock(), &mut child);
    drop(slave);
    drop(master);
    let Ok(status) = status.or_else(|_| child.wait()) else {
        return Some(ExitCode::FAILURE);
    };
    if let Some(signal) = status.signal() {
        // SAFETY: restore default handling and reproduce the child's signal exit.
        unsafe {
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
        return Some(ExitCode::from((128 + signal) as u8));
    }
    Some(ExitCode::from(status.code().unwrap_or(1) as u8))
}

fn relay(master: &mut File, out: &mut impl Write, child: &mut Child) -> io::Result<ExitStatus> {
    // Match whole tokens first so a filename or a longer ID is never partly linked.
    let tokens = Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]|[a-zA-Z0-9_.-]+").unwrap();
    let ids =
        Regex::new(r"^([a-zA-Z0-9_]+(?:-[a-zA-Z0-9_]+)*)-([a-zA-Z0-9]+)((?:\.[0-9]+)*)$").unwrap();
    let mut buf = [0; 8192];
    let mut partial = Vec::new();
    loop {
        let status = child.try_wait()?;
        let mut fd = libc::pollfd {
            fd: master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // A pager prompt or progress message might end without a newline.
        let timeout = if status.is_some() {
            0 // The child exited; drain queued output before releasing the slave.
        } else if partial.is_empty() {
            100
        } else {
            25
        };
        // SAFETY: fd points to one initialized pollfd.
        match unsafe { libc::poll(&mut fd, 1, timeout) } {
            0 => {
                write_links(out, &partial, &tokens, &ids)?;
                out.flush()?;
                partial.clear();
                if let Some(status) = status {
                    return Ok(status);
                }
                continue;
            }
            -1 => {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e);
            }
            _ => {}
        }
        let n = match master.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.raw_os_error() == Some(libc::EIO) => break, // Linux PTY EOF
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        for part in buf[..n].split_inclusive(|&b| b == b'\n' || b == b'\r') {
            partial.extend_from_slice(part);
            if matches!(part.last(), Some(b'\n' | b'\r')) || partial.len() >= 64 * 1024 {
                write_links(out, &partial, &tokens, &ids)?;
                partial.clear();
            }
        }
        out.flush()?;
    }
    write_links(out, &partial, &tokens, &ids)?;
    out.flush()?;
    child.wait()
}

fn write_links(out: &mut impl Write, line: &[u8], tokens: &Regex, ids: &Regex) -> io::Result<()> {
    // Leave existing terminal hyperlink/control strings intact.
    if line
        .windows(2)
        .any(|pair| matches!(pair, b"\x1b]" | b"\x1bP"))
    {
        return out.write_all(line);
    }
    let mut offset = 0;
    let mut saw_word = false;
    for m in tokens.find_iter(line) {
        let token = m.as_bytes();
        if token.starts_with(b"\x1b") || !token.iter().any(u8::is_ascii_alphanumeric) {
            continue;
        }
        let first_word = !saw_word;
        saw_word = true;
        let id = token.strip_suffix(b".").unwrap_or(token);
        let Some(parts) = ids.captures(id) else {
            continue;
        };
        let before = &line[..m.start()];
        let after = &line[m.end()..];
        if matches!(before.last(), Some(b'/' | b'@')) || matches!(after.first(), Some(b'/' | b'@'))
        {
            continue;
        }
        let root = &parts[2];
        let looks_generated = parts[1].iter().any(u8::is_ascii_alphabetic)
            && (!parts[3].is_empty()
                || ((3..=8).contains(&root.len())
                    && root.iter().any(u8::is_ascii_digit)
                    && root.iter().any(u8::is_ascii_alphabetic)));
        if !looks_generated && !issue_field(first_word, before, after) {
            continue;
        }
        out.write_all(&line[offset..m.start()])?;
        out.write_all(b"\x1b]8;;vega-bead:")?;
        out.write_all(id)?;
        out.write_all(b"\x1b\\")?;
        out.write_all(id)?;
        out.write_all(b"\x1b]8;;\x1b\\")?;
        offset = m.start() + id.len();
    }
    out.write_all(&line[offset..])
}

// bd marks ID fields in issue rows, dependency rows and mutation feedback.
// Outside these fields, color alone cannot distinguish IDs from prose.
fn issue_field(first_word: bool, before: &[u8], after: &[u8]) -> bool {
    let priority = after.strip_prefix(b" P").and_then(|rest| rest.first());
    let status = ["○", "◐", "●", "✓", "❄"].iter().any(|icon| {
        before
            .windows(icon.len())
            .any(|span| span == icon.as_bytes())
    });
    (first_word && (status || after.starts_with(b":") || matches!(priority, Some(b'0'..=b'4'))))
        || [b" issue: ".as_slice(), b" Closed ", b" Reopened "]
            .iter()
            .any(|verb| before.ends_with(verb))
        || (before.iter().all(u8::is_ascii_whitespace) && after.iter().all(u8::is_ascii_whitespace))
}
