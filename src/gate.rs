//! What a connection must pass before TLS starts: the caller's address must be allowed, and
//! at most `MAX_CONNECTIONS` may be open at once. A connection that fails either is closed
//! at once, so a stranger can't make the helper do a TLS handshake or hold its sockets. The
//! API checks the address again for each request.
use crate::net::{self, Cidr};
use axum_server::accept::Accept;
use std::future::Ready;
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Connections open at once. Dashledge keeps one or two per machine; the rest is headroom.
pub const MAX_CONNECTIONS: usize = 64;

#[derive(Clone)]
pub struct Gate {
    allow: Arc<Vec<Cidr>>,
    open: Arc<Semaphore>,
}

impl Gate {
    pub fn new(allow: Vec<Cidr>, max: usize) -> Gate {
        Gate {
            allow: Arc::new(allow),
            open: Arc::new(Semaphore::new(max)),
        }
    }

    /// A permit for a connection from `peer`, held until the connection closes.
    pub fn admit(&self, peer: IpAddr) -> io::Result<OwnedSemaphorePermit> {
        if !net::allowed(net::normalize(peer), &self.allow) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "address not allowed",
            ));
        }
        self.open
            .clone()
            .try_acquire_owned()
            .map_err(|_| io::Error::other("too many connections"))
    }

    /// Connections open now.
    pub fn open(&self, max: usize) -> usize {
        max - self.open.available_permits()
    }
}

/// A connection that the gate let in. Dropping it frees its place.
pub struct Held {
    stream: TcpStream,
    _permit: OwnedSemaphorePermit,
}

impl AsyncRead for Held {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Held {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write_vectored(cx, bufs)
    }
    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }
}

impl<S> Accept<TcpStream, S> for Gate {
    type Stream = Held;
    type Service = S;
    type Future = Ready<io::Result<(Held, S)>>;

    fn accept(&self, stream: TcpStream, service: S) -> Self::Future {
        let held = stream.peer_addr().and_then(|peer| {
            let permit = self.admit(peer.ip())?;
            stream.set_nodelay(true)?;
            Ok(Held {
                stream,
                _permit: permit,
            })
        });
        std::future::ready(held.map(|held| (held, service)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strangers_are_turned_away_before_tls() {
        let gate = Gate::new(vec![], 4);
        for ok in [
            "127.0.0.1",
            "192.168.1.20",
            "10.0.0.5",
            "100.101.102.103",
            "::ffff:192.168.1.20",
        ] {
            assert!(gate.admit(ok.parse().unwrap()).is_ok(), "{ok}");
        }
        for stranger in ["8.8.8.8", "203.0.113.9", "2001:db8::1", "::ffff:8.8.8.8"] {
            let refused = gate.admit(stranger.parse().unwrap()).unwrap_err();
            assert_eq!(
                refused.kind(),
                io::ErrorKind::PermissionDenied,
                "{stranger}"
            );
        }
        let allowed = Gate::new(vec![Cidr::parse("203.0.113.0/24").unwrap()], 4);
        assert!(
            allowed.admit("203.0.113.9".parse().unwrap()).is_ok(),
            "helper.toml's allow list"
        );
    }

    #[test]
    fn open_connections_are_capped_and_freed_on_close() {
        let gate = Gate::new(vec![], 2);
        let lan: IpAddr = "192.168.1.20".parse().unwrap();
        let first = gate.admit(lan).unwrap();
        let _second = gate.admit(lan).unwrap();
        assert!(gate.admit(lan).is_err(), "a third waits for a place");
        assert_eq!(gate.open(2), 2);
        drop(first);
        assert!(gate.admit(lan).is_ok(), "closing one frees its place");
    }
}
