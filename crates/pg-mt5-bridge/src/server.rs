//! Single-owner synchronous loopback TCP (`127.0.0.1`) server for `ProtoGenBridge.mq5`.
//!
//! Enforces strict loopback binding, bounded frame size, read/write timeouts,
//! and correlated `request_id` request/response framing.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use crate::error::BridgeError;
use crate::guard::verify_loopback_host;
use crate::protocol::{decode_frame, encode_frame, BridgeRequest, BridgeResponse, MAX_FRAME_BYTES};

/// Loopback TCP server listening for a single `ProtoGenBridge.mq5` terminal connection.
pub struct TcpBridgeServer {
    listener: TcpListener,
    bound_port: u16,
}

impl TcpBridgeServer {
    /// Binds strictly to `host:port` (rejects any host other than `"127.0.0.1"`).
    pub fn bind(host: &str, port: u16) -> Result<Self, BridgeError> {
        verify_loopback_host(host)?;
        let addr = format!("{host}:{port}");
        let listener = TcpListener::bind(&addr).map_err(|err| BridgeError::InvalidFrame {
            reason: format!("failed to bind {addr}: {err}"),
        })?;
        let bound_port = listener
            .local_addr()
            .map_err(|err| BridgeError::InvalidFrame {
                reason: format!("failed to read local_addr: {err}"),
            })?
            .port();
        Ok(Self {
            listener,
            bound_port,
        })
    }

    /// Returns the actual bound TCP port (useful when binding to ephemeral port `0`).
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.bound_port
    }

    /// Accepts one MT5 bridge client and configures safe read/write timeouts.
    pub fn accept_one(&self, io_timeout: Duration) -> Result<TcpBridgeSession, BridgeError> {
        let (stream, _addr) = self
            .listener
            .accept()
            .map_err(|err| BridgeError::InvalidFrame {
                reason: format!("accept failed: {err}"),
            })?;
        stream
            .set_read_timeout(Some(io_timeout))
            .map_err(|err| BridgeError::InvalidFrame {
                reason: format!("set_read_timeout failed: {err}"),
            })?;
        stream
            .set_write_timeout(Some(io_timeout))
            .map_err(|err| BridgeError::InvalidFrame {
                reason: format!("set_write_timeout failed: {err}"),
            })?;
        stream
            .set_nodelay(true)
            .map_err(|err| BridgeError::InvalidFrame {
                reason: format!("set_nodelay failed: {err}"),
            })?;
        let reader =
            BufReader::new(
                stream
                    .try_clone()
                    .map_err(|err| BridgeError::InvalidFrame {
                        reason: format!("stream clone failed: {err}"),
                    })?,
            );
        Ok(TcpBridgeSession {
            writer: stream,
            reader,
        })
    }
}

/// Active single-owner IPC session communicating with one MT5 terminal EA.
pub struct TcpBridgeSession {
    writer: TcpStream,
    reader: BufReader<TcpStream>,
}

impl TcpBridgeSession {
    /// Encodes and sends a single newline-delimited JSON [`BridgeRequest`].
    pub fn send_request(&mut self, req: &BridgeRequest) -> Result<(), BridgeError> {
        let bytes = encode_frame(req)?;
        self.writer
            .write_all(&bytes)
            .map_err(|err| BridgeError::InvalidFrame {
                reason: format!("write_all failed: {err}"),
            })?;
        self.writer
            .flush()
            .map_err(|err| BridgeError::InvalidFrame {
                reason: format!("flush failed: {err}"),
            })?;
        Ok(())
    }

    /// Reads one bounded newline-delimited JSON line and decodes it as [`BridgeResponse`].
    pub fn read_response(&mut self) -> Result<BridgeResponse, BridgeError> {
        let max_read = MAX_FRAME_BYTES + 2;
        let mut buf = Vec::new();
        let n = self
            .reader
            .by_ref()
            .take((max_read + 1) as u64)
            .read_until(b'\n', &mut buf)
            .map_err(|err| BridgeError::InvalidFrame {
                reason: format!("read_line failed: {err}"),
            })?;
        if n == 0 {
            return Err(BridgeError::InvalidFrame {
                reason: "peer closed TCP connection".to_owned(),
            });
        }
        if buf.len() > max_read {
            return Err(BridgeError::FrameTooLarge {
                len: buf.len(),
                max: MAX_FRAME_BYTES,
            });
        }
        decode_frame(&buf)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::thread;

    use crate::protocol::{BridgeCommand, SCHEMA_VERSION};

    use super::*;

    #[test]
    fn round_trips_ping_over_real_loopback_tcp() {
        let server = TcpBridgeServer::bind("127.0.0.1", 0).unwrap();
        let port = server.port();

        let client = thread::spawn(move || {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let req: BridgeRequest = decode_frame(line.as_bytes()).unwrap();
            assert_eq!(req.request_id, "ping-1");

            let resp = BridgeResponse {
                kind: "response".to_owned(),
                schema_version: SCHEMA_VERSION,
                request_id: req.request_id,
                ok: true,
                data: Some(serde_json::json!({ "status": "ok" })),
                error: None,
            };
            let out = encode_frame(&resp).unwrap();
            stream.write_all(&out).unwrap();
            stream.flush().unwrap();
        });

        let mut session = server.accept_one(Duration::from_secs(2)).unwrap();
        session
            .send_request(&BridgeRequest {
                schema_version: SCHEMA_VERSION,
                request_id: "ping-1".to_owned(),
                cmd: BridgeCommand::Ping,
            })
            .unwrap();
        let resp = session.read_response().unwrap();
        assert!(resp.ok);
        assert_eq!(resp.request_id, "ping-1");
        client.join().unwrap();
    }

    #[test]
    fn bind_refuses_non_loopback_interface() {
        assert!(matches!(
            TcpBridgeServer::bind("0.0.0.0", 0),
            Err(BridgeError::NonLoopbackHost { .. })
        ));
    }
}
