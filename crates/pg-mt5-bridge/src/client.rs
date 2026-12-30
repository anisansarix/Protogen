//! Single-owner framed loopback TCP client session separating unsolicited
//! [`BridgeEvent`] frames (`tick`, `heartbeat`) from correlated [`BridgeResponse`]s.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use crate::error::BridgeError;
use crate::protocol::{
    decode_incoming_frame, encode_frame, BridgeCommand, BridgeEvent, BridgeFrame, BridgeRequest,
    BridgeResponse, MAX_FRAME_BYTES, SCHEMA_VERSION,
};

/// Serialized IPC client for one connected `ProtoGenBridge.mq5` terminal.
///
/// Guarantees unsolicited `tick`/`heartbeat` events arriving mid-request are routed
/// to [`Self::events`] instead of failing or corrupting response correlation.
pub struct BridgeClient {
    writer: TcpStream,
    reader: BufReader<TcpStream>,
    event_tx: Sender<BridgeEvent>,
    event_rx: Receiver<BridgeEvent>,
    next_seq: u64,
    io_timeout: Duration,
}

impl BridgeClient {
    /// Wraps an accepted loopback `TcpStream` with read/write timeouts and `TCP_NODELAY`.
    pub fn from_stream(stream: TcpStream, io_timeout: Duration) -> Result<Self, BridgeError> {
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
        let (event_tx, event_rx) = mpsc::channel();
        Ok(Self {
            writer: stream,
            reader,
            event_tx,
            event_rx,
            next_seq: 1,
            io_timeout,
        })
    }

    /// Sends a command and waits up to `io_timeout` for its correlated [`BridgeResponse`],
    /// routing any interleaved unsolicited events into the event queue.
    pub fn call(&mut self, cmd: BridgeCommand) -> Result<BridgeResponse, BridgeError> {
        let req_id = format!("req-{:06}", self.next_seq);
        self.next_seq += 1;

        let req = BridgeRequest {
            schema_version: SCHEMA_VERSION,
            request_id: req_id.clone(),
            cmd,
        };
        let bytes = encode_frame(&req)?;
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

        let deadline = Instant::now() + self.io_timeout;
        loop {
            if Instant::now() > deadline {
                return Err(BridgeError::InvalidFrame {
                    reason: format!("timed out waiting for response to '{req_id}'"),
                });
            }
            match self.read_next_frame()? {
                BridgeFrame::Event(ev) => {
                    let _ = self.event_tx.send(ev);
                }
                BridgeFrame::Response(resp) => {
                    if resp.request_id == req_id {
                        return Ok(resp);
                    }
                    // Mismatched response correlation fails closed.
                    return Err(BridgeError::InvalidFrame {
                        reason: format!(
                            "response correlation mismatch: expected '{req_id}', got '{}'",
                            resp.request_id
                        ),
                    });
                }
            }
        }
    }

    /// Drains all queued unsolicited [`BridgeEvent`]s without blocking.
    #[must_use]
    pub fn drain_events(&self) -> Vec<BridgeEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            out.push(ev);
        }
        out
    }

    /// Returns a reference to the internal event receiver.
    #[must_use]
    pub fn events(&self) -> &Receiver<BridgeEvent> {
        &self.event_rx
    }

    fn read_next_frame(&mut self) -> Result<BridgeFrame, BridgeError> {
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
        decode_incoming_frame(&buf)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::net::TcpListener;
    use std::thread;

    use rust_decimal_macros::dec;

    use crate::protocol::BridgeEventEnvelope;

    use super::*;

    #[test]
    fn routes_interleaved_ticks_and_heartbeat_without_breaking_response() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let peer = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let req: BridgeRequest = crate::protocol::decode_frame(line.as_bytes()).unwrap();

            // Emit 2 ticks + 1 heartbeat BEFORE sending the correlated response.
            for i in 0..2 {
                let tick = BridgeEventEnvelope {
                    kind: "event".to_owned(),
                    schema_version: SCHEMA_VERSION,
                    event: BridgeEvent::Tick {
                        symbol: "EURUSD".to_owned(),
                        bid: dec!(1.08500),
                        ask: dec!(1.08504),
                        spread_points: 4 + i,
                        server_time_raw: "2026-06-15T12:00:01".to_owned(),
                    },
                };
                stream.write_all(&encode_frame(&tick).unwrap()).unwrap();
            }
            let hb = BridgeEventEnvelope {
                kind: "event".to_owned(),
                schema_version: SCHEMA_VERSION,
                event: BridgeEvent::Heartbeat {
                    balance: dec!(25000.00),
                    equity: dec!(25012.50),
                    positions_count: 1,
                    server_time_raw: "2026-06-15T12:00:02".to_owned(),
                },
            };
            stream.write_all(&encode_frame(&hb).unwrap()).unwrap();

            let resp = BridgeResponse {
                kind: "response".to_owned(),
                schema_version: SCHEMA_VERSION,
                request_id: req.request_id,
                ok: true,
                data: Some(serde_json::json!({ "reconciled": true })),
                error: None,
            };
            stream.write_all(&encode_frame(&resp).unwrap()).unwrap();
            stream.flush().unwrap();
        });

        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut client = BridgeClient::from_stream(stream, Duration::from_secs(2)).unwrap();
        let resp = client
            .call(BridgeCommand::ReconcileState { lookback_days: 7 })
            .unwrap();
        assert!(resp.ok);
        let events = client.drain_events();
        assert_eq!(events.len(), 3);
        peer.join().unwrap();
    }

    #[test]
    fn disconnect_mid_request_fails_closed() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let peer = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            drop(stream);
        });
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut client = BridgeClient::from_stream(stream, Duration::from_secs(2)).unwrap();
        assert!(client.call(BridgeCommand::Ping).is_err());
        peer.join().unwrap();
    }

    #[test]
    fn oversized_unterminated_frame_rejected_without_unbounded_read() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let peer = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            let _ = reader.read_line(&mut req_line);
            let chunk = vec![b'A'; 4096];
            for _ in 0..((MAX_FRAME_BYTES / 4096) + 4) {
                if stream.write_all(&chunk).is_err() {
                    break;
                }
            }
            let _ = stream.flush();
        });
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut client = BridgeClient::from_stream(stream, Duration::from_secs(2)).unwrap();
        assert!(matches!(
            client.call(BridgeCommand::Ping),
            Err(BridgeError::FrameTooLarge { .. })
        ));
        peer.join().unwrap();
    }
}
