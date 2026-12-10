//! A fault proxy for HTTP/1.1 in front of a real server: each sync
//! request (`/v1/sync`, or the paths [`Proxy::fault_path`] sets) takes the
//! next fault of a script; other requests pass. One request per
//! connection, so every request meets its own fault.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Pass,
    /// Close the connection before the request reaches the server.
    Reset,
    /// Send half of the request body to the server, then close both sides.
    DropUpload,
    /// Let the server answer, then send only part of its response.
    DropResponse,
    /// Answer this status without asking the server.
    Status(u16),
}

pub struct Proxy {
    pub url: String,
    path: Arc<Mutex<String>>,
    script: Arc<Mutex<VecDeque<Fault>>>,
    log: Arc<Mutex<Vec<Fault>>>,
}

impl Proxy {
    pub fn start(upstream: &str) -> Proxy {
        let upstream = upstream
            .trim_start_matches("http://")
            .trim_end_matches('/')
            .to_string();
        let listener = super::mock::listen();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let path = Arc::new(Mutex::new("/v1/sync".to_string()));
        let script = Arc::new(Mutex::new(VecDeque::new()));
        let log = Arc::new(Mutex::new(Vec::new()));
        let (pa, sc, lg) = (path.clone(), script.clone(), log.clone());
        std::thread::spawn(move || {
            for c in listener.incoming().flatten() {
                let (up, pa, sc, lg) = (upstream.clone(), pa.clone(), sc.clone(), lg.clone());
                std::thread::spawn(move || {
                    let _ = handle(c, &up, &pa, &sc, &lg);
                });
            }
        });
        Proxy {
            url,
            path,
            script,
            log,
        }
    }

    /// The faults go to requests whose path starts with `prefix` (default
    /// `/v1/sync`).
    pub fn fault_path(&self, prefix: &str) {
        *self.path.lock().unwrap() = prefix.to_string();
    }

    /// The faults for the next sync requests, in order; then `Pass`.
    pub fn script(&self, faults: &[Fault]) {
        self.script.lock().unwrap().extend(faults);
    }

    /// Drops the faults not met yet.
    pub fn clear(&self) {
        self.script.lock().unwrap().clear();
    }

    /// The fault each sync request met so far.
    pub fn log(&self) -> Vec<Fault> {
        self.log.lock().unwrap().clone()
    }
}

fn handle(
    mut c: TcpStream,
    upstream: &str,
    path: &Mutex<String>,
    script: &Mutex<VecDeque<Fault>>,
    log: &Mutex<Vec<Fault>>,
) -> std::io::Result<()> {
    c.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut r = BufReader::new(c.try_clone()?);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let mut head = vec![line.clone()];
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        r.read_line(&mut h)?;
        if h.trim_end().is_empty() {
            break;
        }
        let lower = h.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        }
        if !lower.starts_with("connection:") {
            head.push(h);
        }
    }
    head.push("connection: close\r\n\r\n".into());
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    let faulted = format!(" {}", path.lock().unwrap());
    let fault = if line.contains(&faulted) {
        let f = script.lock().unwrap().pop_front().unwrap_or(Fault::Pass);
        log.lock().unwrap().push(f);
        f
    } else {
        Fault::Pass
    };
    match fault {
        Fault::Reset => return c.shutdown(Shutdown::Both),
        Fault::Status(s) => {
            let extra = if s == 429 { "retry-after: 1\r\n" } else { "" };
            write!(
                c,
                "HTTP/1.1 {s} X\r\ncontent-length: 0\r\nconnection: close\r\n{extra}\r\n"
            )?;
            return c.flush();
        }
        _ => {}
    }
    let mut u = TcpStream::connect(upstream)?;
    u.write_all(head.concat().as_bytes())?;
    if fault == Fault::DropUpload {
        u.write_all(&body[..body.len() / 2])?;
        u.flush()?;
        u.shutdown(Shutdown::Both)?;
        return c.shutdown(Shutdown::Both);
    }
    u.write_all(&body)?;
    u.flush()?;
    let mut resp = Vec::new();
    u.read_to_end(&mut resp)?;
    if fault == Fault::DropResponse {
        c.write_all(&resp[..resp.len() * 2 / 3])?;
        c.flush()?;
        return c.shutdown(Shutdown::Both);
    }
    c.write_all(&resp)?;
    c.flush()
}
