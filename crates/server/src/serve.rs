//! The accept loop: `axum::serve` with the connection limits that it
//! leaves out.
//!
//! A connection that sends nothing, or stays idle between requests, for
//! `idle` closes ([`IdleIo`]); a client must send a request's headers
//! within `idle` too. Without them, a client could hold any number of
//! connections for ever. Slow bodies: the router's body layers
//! ([`crate::app::router`]). WebSockets: their own pings ([`crate::live`]).

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use hyper_util::server::graceful::GracefulShutdown;
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, Sleep};

/// How long [`serve`] waits for open connections at shutdown.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(20);

/// Serves `router` on `listener` until `shutdown` completes, then waits up
/// to [`SHUTDOWN_GRACE`] for open requests.
pub async fn serve(
    listener: TcpListener,
    router: Router,
    idle: Duration,
    shutdown: impl Future<Output = ()>,
) {
    let mut builder = Builder::new(TokioExecutor::new());
    builder
        .http1()
        .timer(TokioTimer::new())
        .header_read_timeout(idle);
    builder
        .http2()
        .timer(TokioTimer::new())
        .enable_connect_protocol()
        .keep_alive_interval(Some(idle));
    let graceful = GracefulShutdown::new();
    tokio::pin!(shutdown);
    loop {
        let stream = tokio::select! {
            r = listener.accept() => match r {
                Ok((s, _)) => s,
                Err(e) => {
                    // Out of file descriptors, for example: wait, do not spin.
                    tracing::warn!("accept: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            _ = &mut shutdown => break,
        };
        let _ = stream.set_nodelay(true);
        let state = Arc::new(ConnState::default());
        let io = IdleIo {
            io: stream,
            state: state.clone(),
            limit: idle,
            timer: Box::pin(tokio::time::sleep(idle)),
        };
        let svc = TowerToHyperService::new(router.clone());
        let svc = hyper::service::service_fn(move |req| {
            let busy = Busy::new(state.clone());
            let fut = hyper::service::Service::call(&svc, req);
            async move {
                let r = fut.await;
                if let Ok(r) = &r
                    && r.status() == StatusCode::SWITCHING_PROTOCOLS
                {
                    // A WebSocket: it has its own pings and limits.
                    busy.0.upgraded.store(true, Ordering::SeqCst);
                }
                drop(busy);
                r
            }
        });
        let conn = builder
            .serve_connection_with_upgrades(TokioIo::new(io), svc)
            .into_owned();
        let conn = graceful.watch(conn);
        tokio::spawn(async move {
            if let Err(e) = conn.await {
                tracing::debug!("connection: {e}");
            }
        });
    }
    drop(listener);
    tokio::select! {
        _ = graceful.shutdown() => {}
        _ = tokio::time::sleep(SHUTDOWN_GRACE) => tracing::warn!("shutdown: closing open connections"),
    }
}

/// What [`IdleIo`] needs to know about its connection.
#[derive(Default)]
struct ConnState {
    /// Requests in progress.
    busy: AtomicUsize,
    /// The connection became a WebSocket.
    upgraded: AtomicBool,
}

/// One request in progress, until dropped.
struct Busy(Arc<ConnState>);

impl Busy {
    fn new(s: Arc<ConnState>) -> Busy {
        s.busy.fetch_add(1, Ordering::SeqCst);
        Busy(s)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A connection that ends (reads EOF) when it moved no byte for `limit`
/// while no request was in progress: a client that connects and sends
/// nothing, or keeps an idle connection. hyper's header timeout starts
/// only at the first byte of a request.
struct IdleIo {
    io: TcpStream,
    state: Arc<ConnState>,
    limit: Duration,
    timer: Pin<Box<Sleep>>,
}

impl IdleIo {
    fn moved(&mut self) {
        let at = Instant::now() + self.limit;
        self.timer.as_mut().reset(at);
    }

    fn idle(&self) -> bool {
        self.state.busy.load(Ordering::SeqCst) == 0 && !self.state.upgraded.load(Ordering::SeqCst)
    }

    /// Restarts the timer after `r` wrote bytes.
    fn wrote(&mut self, r: Poll<io::Result<usize>>) -> Poll<io::Result<usize>> {
        if matches!(r, Poll::Ready(Ok(n)) if n > 0) {
            self.moved();
        }
        r
    }
}

impl AsyncRead for IdleIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        match Pin::new(&mut self.io).poll_read(cx, buf) {
            Poll::Ready(r) => {
                if buf.filled().len() > before {
                    self.moved();
                }
                Poll::Ready(r)
            }
            Poll::Pending => {
                while self.timer.as_mut().poll(cx).is_ready() {
                    if self.idle() {
                        return Poll::Ready(Ok(()));
                    }
                    self.moved();
                }
                Poll::Pending
            }
        }
    }
}

impl AsyncWrite for IdleIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let r = Pin::new(&mut self.io).poll_write(cx, buf);
        self.wrote(r)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let r = Pin::new(&mut self.io).poll_write_vectored(cx, bufs);
        self.wrote(r)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}
