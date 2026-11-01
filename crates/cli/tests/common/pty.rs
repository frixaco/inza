//! Runs `inza` on a pseudo-terminal, for the interactive commands: the
//! test types lines and waits for the text it expects.

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Pty {
    master: std::fs::File,
    out: Arc<Mutex<String>>,
    /// Where the next [`Pty::expect`] starts to look.
    seen: usize,
    child: Child,
    /// Stops the reader, which holds the other handle of the master.
    stop: Arc<AtomicBool>,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl Pty {
    pub fn spawn(mut cmd: Command) -> Pty {
        // `openpty` opens both ends without close-on-exec. A child that
        // inherits a master keeps that terminal open after the test closes
        // it, so each end gets close-on-exec at once, and no other `Pty`
        // spawns a child meanwhile. (A command that another test spawns
        // meanwhile can still inherit one; it ends on its own.)
        static OPEN: Mutex<()> = Mutex::new(());
        let guard = OPEN.lock().unwrap();
        let (mut m, mut s) = (0, 0);
        let r = unsafe {
            libc::openpty(
                &mut m,
                &mut s,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(r, 0, "openpty");
        for fd in [m, s] {
            assert_eq!(
                unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
                0
            );
        }
        let master = unsafe { std::fs::File::from_raw_fd(m) };
        let slave = unsafe { OwnedFd::from_raw_fd(s) };
        cmd.stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave));
        // Plain text, so the tests can expect it, unless a test sets TERM.
        if !cmd.get_envs().any(|(k, _)| k == "TERM") {
            cmd.env("TERM", "dumb");
        }
        let child = cmd.spawn().expect("inza runs");
        drop(guard);
        // `cmd` still holds the slave ends; drop it, so the master reads
        // EOF when the child exits.
        drop(cmd);
        let out = Arc::new(Mutex::new(String::new()));
        let mut reader = master.try_clone().unwrap();
        let sink = out.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let reader = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while !stopped.load(Ordering::SeqCst) {
                // Waits at most 50 ms, so a stop is seen soon.
                let mut p = libc::pollfd {
                    fd: reader.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                if unsafe { libc::poll(&mut p, 1, 50) } <= 0 {
                    continue;
                }
                match reader.read(&mut buf) {
                    Ok(n) if n > 0 => sink
                        .lock()
                        .unwrap()
                        .push_str(&String::from_utf8_lossy(&buf[..n])),
                    _ => break,
                }
            }
        });
        Pty {
            master,
            out,
            seen: 0,
            child,
            stop,
            reader: Some(reader),
        }
    }

    /// Waits until the output after the last match contains `text`, and
    /// returns the output up to and including it.
    pub fn expect(&mut self, text: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            {
                let out = self.out.lock().unwrap();
                if let Some(i) = out[self.seen..].find(text) {
                    let end = self.seen + i + text.len();
                    let got = out[self.seen..end].to_string();
                    self.seen = end;
                    return got;
                }
                if Instant::now() > deadline {
                    panic!("no {text:?} in the output after:\n{}", &out[self.seen..]);
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Types a line.
    pub fn line(&mut self, s: &str) {
        self.master.write_all(format!("{s}\n").as_bytes()).unwrap();
        self.master.flush().unwrap();
    }

    /// Ends the input (Ctrl-D at the start of a line).
    pub fn eof(&mut self) {
        self.master.write_all(&[4]).unwrap();
        self.master.flush().unwrap();
    }

    /// Sends SIGINT, as Ctrl-C at a terminal does.
    pub fn interrupt(&mut self) {
        let pid = i32::try_from(self.child.id()).unwrap();
        assert_eq!(unsafe { libc::kill(pid, libc::SIGINT) }, 0);
    }

    /// Closes the terminal, as when its window closes, and waits for the
    /// exit. No hangup signal is sent: the child has no controlling
    /// terminal, as under `nohup`. Returns the status code.
    pub fn hangup(mut self) -> Option<i32> {
        self.stop.store(true, Ordering::SeqCst);
        self.reader.take().unwrap().join().unwrap();
        drop(self.master);
        self.child.wait().unwrap().code()
    }

    /// Waits for the exit and returns the status code.
    pub fn wait(mut self) -> Option<i32> {
        self.child.wait().unwrap().code()
    }
}
