//! Standard-library TCP adapter for the socket-independent peer connection.
//!
//! This module deliberately uses std::net and adds no async-runtime
//! dependency. A runtime or event loop can own the listener and streams,
//! repeatedly calling read_once and flush_writes when they are ready.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

use crate::p2p_peer::{PeerConnection, PeerConnectionError};

#[derive(Debug)]
pub enum PeerTcpError {
    Io(io::Error),
    Connection(PeerConnectionError),
    Disconnected,
    /// Nonblocking socket has no data or capacity available yet.
    WouldBlock,
}

impl From<io::Error> for PeerTcpError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<PeerConnectionError> for PeerTcpError {
    fn from(error: PeerConnectionError) -> Self {
        Self::Connection(error)
    }
}

/// TCP listener wrapper. Nonblocking mode is useful for event-loop integration.
pub struct PeerTcpListener {
    listener: TcpListener,
}

impl PeerTcpListener {
    pub fn bind(address: SocketAddr, nonblocking: bool) -> Result<Self, PeerTcpError> {
        let listener = TcpListener::bind(address)?;
        listener.set_nonblocking(nonblocking)?;
        Ok(Self { listener })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, PeerTcpError> {
        Ok(self.listener.local_addr()?)
    }

    /// Accept one connection. WouldBlock is returned as the underlying I/O
    /// error when the listener is nonblocking and no peer is waiting.
    pub fn accept(&self) -> Result<(PeerTcpStream, SocketAddr), PeerTcpError> {
        loop {
            match self.listener.accept() {
                Ok((stream, address)) => return Ok((PeerTcpStream::new(stream), address)),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    return Err(PeerTcpError::WouldBlock);
                }
                // Retry interrupted syscalls without recursive stack growth.
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(PeerTcpError::Io(error)),
            }
        }
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> Result<(), PeerTcpError> {
        self.listener.set_nonblocking(nonblocking)?;
        Ok(())
    }
}

/// A connected TCP stream with bounded read buffers and peer write-queue
/// integration. It does not own the PeerConnection, allowing the caller to
/// retain protocol/application state separately.
pub struct PeerTcpStream {
    stream: TcpStream,
}

impl PeerTcpStream {
    pub fn new(stream: TcpStream) -> Self {
        Self { stream }
    }

    pub fn connect(address: SocketAddr, timeout: Duration) -> Result<Self, PeerTcpError> {
        Ok(Self::new(TcpStream::connect_timeout(&address, timeout)?))
    }

    pub fn peer_addr(&self) -> Result<SocketAddr, PeerTcpError> {
        Ok(self.stream.peer_addr()?)
    }

    pub fn local_addr(&self) -> Result<SocketAddr, PeerTcpError> {
        Ok(self.stream.local_addr()?)
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> Result<(), PeerTcpError> {
        self.stream.set_nonblocking(nonblocking)?;
        Ok(())
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<(), PeerTcpError> {
        self.stream.set_read_timeout(timeout)?;
        Ok(())
    }

    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> Result<(), PeerTcpError> {
        self.stream.set_write_timeout(timeout)?;
        Ok(())
    }

    pub fn shutdown(&self) -> Result<(), PeerTcpError> {
        self.stream.shutdown(std::net::Shutdown::Both)?;
        Ok(())
    }

    /// Read at most buffer.len() bytes and feed them to the peer connection.
    /// Returns application messages. A zero-byte read means orderly EOF and
    /// is reported as Disconnected; WouldBlock is reported distinctly so callers
    /// can retry without treating the peer as disconnected.
    pub fn read_once(
        &mut self,
        connection: &mut PeerConnection,
        buffer: &mut [u8],
    ) -> Result<Vec<crate::p2p_message::PeerMessage>, PeerTcpError> {
        if buffer.is_empty() {
            return Ok(Vec::new());
        }
        loop {
            match self.stream.read(buffer) {
                Ok(0) => return Err(PeerTcpError::Disconnected),
                Ok(count) => return Ok(connection.receive(&buffer[..count])?),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    return Err(PeerTcpError::WouldBlock);
                }
                Err(error) => return Err(PeerTcpError::Io(error)),
            }
        }
    }

    /// Write one bounded chunk from the peer's ordered output queue.
    /// Returns bytes accepted by the operating system; zero indicates no
    /// progress and the caller should wait for writability before retrying.
    pub fn flush_writes(
        &mut self,
        connection: &mut PeerConnection,
        max_chunk_bytes: usize,
    ) -> Result<usize, PeerTcpError> {
        let chunk = match connection.pending_write(max_chunk_bytes) {
            Some(chunk) => chunk.to_vec(),
            None => return Ok(0),
        };
        loop {
            match self.stream.write(&chunk) {
                Ok(0) => return Ok(0),
                Ok(written) => {
                    connection.record_written(written)?;
                    return Ok(written);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    return Err(PeerTcpError::WouldBlock);
                }
                Err(error) => return Err(PeerTcpError::Io(error)),
            }
        }
    }

    pub fn try_clone(&self) -> Result<Self, PeerTcpError> {
        Ok(Self::new(self.stream.try_clone()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    #[test]
    fn listener_accepts_local_tcp_connection() {
        let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let listener = PeerTcpListener::bind(address, false).unwrap();
        let bound = listener.local_addr().unwrap();

        let client = TcpStream::connect(bound).unwrap();
        let (server, remote) = listener.accept().unwrap();

        assert_eq!(server.peer_addr().unwrap(), remote);
        assert_eq!(client.peer_addr().unwrap(), server.local_addr().unwrap());
    }

    #[test]
    fn nonblocking_listener_reports_would_block_when_no_peer_is_waiting() {
        let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let listener = PeerTcpListener::bind(address, true).unwrap();

        assert!(matches!(listener.accept(), Err(PeerTcpError::WouldBlock)));
    }

    #[test]
    fn connect_timeout_establishes_local_stream() {
        let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let listener = TcpListener::bind(address).unwrap();
        let bound = listener.local_addr().unwrap();

        let client = PeerTcpStream::connect(bound, Duration::from_secs(1)).unwrap();
        let (accepted, _) = listener.accept().unwrap();
        assert_eq!(client.peer_addr().unwrap(), accepted.local_addr().unwrap());
    }

    #[test]
    fn nonblocking_read_and_write_configuration_is_exposed() {
        let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let listener = TcpListener::bind(address).unwrap();
        let bound = listener.local_addr().unwrap();
        let mut client = PeerTcpStream::connect(bound, Duration::from_secs(1)).unwrap();
        let _ = listener.accept().unwrap();

        client.set_nonblocking(true).unwrap();
        client.set_read_timeout(None).unwrap();
        client.set_write_timeout(None).unwrap();
    }
}
