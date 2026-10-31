//! Runs `inza` on a pseudo-terminal, for the interactive commands: the
//! test types lines and waits for the text it expects.

use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Pty {
    master: std::fs::File,
    out: Arc<Mutex<String>>,
    /// Where the next [`Pty::expect`] starts to look.
    seen: usize,
    child: Child,
}

impl Pty {
    pub fn spawn(mut cmd: Command) -> Pty {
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
        // `cmd` still holds the slave ends; drop it, so the master reads
        // EOF when the child exits.
        drop(cmd);
        let out = Arc::new(Mutex::new(String::new()));
        let mut reader = master.try_clone().unwrap();
        let sink = out.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                sink.lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        });
        Pty {
            master,
            out,
            seen: 0,
            child,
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

    /// Waits for the exit and returns the status code.
    pub fn wait(mut self) -> Option<i32> {
        self.child.wait().unwrap().code()
    }
}
