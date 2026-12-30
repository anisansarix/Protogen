//! Single-owner framed loopback TCP client for `ninjatrader/ProtoGenNt8Bridge.cs`.
//!
//! Routes interleaved unsolicited [`Nt8Event`] frames (`heartbeat`, `tick`, `bar_closed`,
//! `execution_fill`) to an internal channel while preserving strict request/response
//! correlation and fail-closed `reconciled` state tracking.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use crate::error::Nt8BridgeError;
use crate::guard::{
    validate_bracket_entry, validate_contract_symbol, validate_favorable_sl_ratchet,
    verify_handshake_binding, verify_loopback_host, HandshakePolicy,
};
use crate::protocol::{
    decode_incoming_frame, encode_frame, BracketEntryRequest, ModifySlRequest, Nt8Bar, Nt8Command,
    Nt8Event, Nt8Frame, Nt8HandshakeAck, Nt8Request, Nt8Response, Nt8SymbolSpec, MAX_FRAME_BYTES,
    SCHEMA_VERSION,
};
use crate::reconcile::{
    reconcile_startup_state, Nt8ReconciliationReport, Nt8ReconciliationSnapshot,
};

/// Serialized loopback IPC client for one NinjaTrader 8 `ProtoGenNt8Bridge.cs` listener.
pub struct Nt8BridgeClient {
    writer: TcpStream,
    reader: BufReader<TcpStream>,
    event_tx: Sender<Nt8Event>,
    event_rx: Receiver<Nt8Event>,
    next_seq: u64,
    io_timeout: Duration,
    reconciled: bool,
}

impl Nt8BridgeClient {
    /// Connects strictly to a loopback `127.0.0.1:port` NinjaScript listener.
    pub fn connect(host: &str, port: u16, io_timeout: Duration) -> Result<Self, Nt8BridgeError> {
        verify_loopback_host(host)?;
        let addr = format!("{host}:{port}")
            .parse()
            .map_err(|err| Nt8BridgeError::Connection {
                reason: format!("invalid socket address '{host}:{port}': {err}"),
            })?;
        let stream = TcpStream::connect_timeout(&addr, io_timeout).map_err(|err| {
            Nt8BridgeError::Connection {
                reason: format!("connect_timeout to {addr} failed: {err}"),
            }
        })?;
        Self::from_stream(stream, io_timeout)
    }

    /// Wraps an established loopback `TcpStream` with read/write timeouts and `TCP_NODELAY`.
    pub fn from_stream(stream: TcpStream, io_timeout: Duration) -> Result<Self, Nt8BridgeError> {
        stream
            .set_read_timeout(Some(io_timeout))
            .map_err(|err| Nt8BridgeError::Connection {
                reason: format!("set_read_timeout failed: {err}"),
            })?;
        stream
            .set_write_timeout(Some(io_timeout))
            .map_err(|err| Nt8BridgeError::Connection {
                reason: format!("set_write_timeout failed: {err}"),
            })?;
        stream
            .set_nodelay(true)
            .map_err(|err| Nt8BridgeError::Connection {
                reason: format!("set_nodelay failed: {err}"),
            })?;
        let reader =
            BufReader::new(
                stream
                    .try_clone()
                    .map_err(|err| Nt8BridgeError::Connection {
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
            reconciled: false,
        })
    }

    /// Returns `true` only after a clean [`Self::reconcile_state`] completed with zero
    /// unprotected positions (managed or manual) and no subsequent disconnect/error.
    #[must_use]
    pub const fn is_reconciled(&self) -> bool {
        self.reconciled
    }

    /// Returns the configured I/O timeout duration.
    #[must_use]
    pub const fn io_timeout(&self) -> Duration {
        self.io_timeout
    }

    /// Performs account-name and SIM-interlock handshake validation.
    pub fn handshake(
        &mut self,
        policy: &HandshakePolicy,
    ) -> Result<Nt8HandshakeAck, Nt8BridgeError> {
        self.reconciled = false;
        let resp = self.call(Nt8Command::Handshake {
            expected_account: policy.expected_account.clone(),
            require_sim: policy.require_sim,
            auth_token: policy.auth_token.clone().unwrap_or_default(),
        })?;
        let ack: Nt8HandshakeAck = parse_ok_data(resp, "handshake")?;
        verify_handshake_binding(policy, &ack)?;
        Ok(ack)
    }

    /// Queries full broker state and runs [`reconcile_startup_state`].
    ///
    /// Updates [`Self::is_reconciled`] to `report.safe_to_resume_entries` (fail-closed).
    pub fn reconcile_state(
        &mut self,
        lookback_days: u32,
    ) -> Result<Nt8ReconciliationReport, Nt8BridgeError> {
        let resp = self
            .call(Nt8Command::ReconcileState { lookback_days })
            .inspect_err(|_| {
                self.reconciled = false;
            })?;
        let snapshot: Nt8ReconciliationSnapshot = parse_ok_data(resp, "reconcile_state")
            .inspect_err(|_| {
                self.reconciled = false;
            })?;
        let report = reconcile_startup_state(&snapshot);
        self.reconciled = report.safe_to_resume_entries;
        Ok(report)
    }

    /// Fetches live contract specification for an explicit futures contract symbol.
    pub fn get_symbol_spec(&mut self, symbol: &str) -> Result<Nt8SymbolSpec, Nt8BridgeError> {
        validate_contract_symbol(symbol)?;
        let resp = self.call(Nt8Command::GetSymbolSpec {
            symbol: symbol.to_owned(),
        })?;
        parse_ok_data(resp, "get_symbol_spec")
    }

    /// Fetches closed historical bars with UTC timestamps.
    pub fn fetch_bars(
        &mut self,
        symbol: &str,
        timeframe: &str,
        count: u32,
    ) -> Result<Vec<Nt8Bar>, Nt8BridgeError> {
        validate_contract_symbol(symbol)?;
        let resp = self.call(Nt8Command::FetchBars {
            symbol: symbol.to_owned(),
            timeframe: timeframe.to_owned(),
            count,
        })?;
        parse_ok_data(resp, "fetch_bars")
    }

    /// Validates and submits a market entry paired with a mandatory OCO Stop-Loss bracket.
    ///
    /// Fails closed if the entry request violates safety guards OR if the bridge is not
    /// currently reconciled (`!self.is_reconciled()`).
    pub fn submit_entry_bracket(
        &mut self,
        req: &BracketEntryRequest,
    ) -> Result<Nt8Response, Nt8BridgeError> {
        validate_bracket_entry(req)?;
        if !self.reconciled {
            return Err(Nt8BridgeError::NotReconciled {
                reason: "run reconcile_state with safe_to_resume_entries == true before entries"
                    .to_owned(),
            });
        }
        let resp = self.call(Nt8Command::from_bracket_entry(req))?;
        ensure_ok(resp)
    }

    /// Validates favorable-only Stop-Loss tightening and sends `modify_sl`.
    pub fn modify_sl(&mut self, req: &ModifySlRequest) -> Result<Nt8Response, Nt8BridgeError> {
        validate_contract_symbol(&req.symbol)?;
        validate_favorable_sl_ratchet(req.direction, req.current_stop_loss, req.new_stop_loss)?;
        let resp = self.call(Nt8Command::from_modify_sl(req))?;
        ensure_ok(resp)
    }

    /// Closes an open position (always allowed regardless of `reconciled` state).
    pub fn close_position(
        &mut self,
        position_id: &str,
        symbol: &str,
        signal_tag: &str,
        emergency_flatten: bool,
    ) -> Result<Nt8Response, Nt8BridgeError> {
        let resp = self.call(Nt8Command::ClosePosition {
            position_id: position_id.to_owned(),
            symbol: symbol.to_owned(),
            signal_tag: signal_tag.to_owned(),
            emergency_flatten,
        })?;
        ensure_ok(resp)
    }

    /// Emergency flattens all open positions and cancels working orders (never blocked by guards).
    pub fn flatten_all(&mut self, reason: &str) -> Result<Nt8Response, Nt8BridgeError> {
        let resp = self.call(Nt8Command::FlattenAll {
            reason: reason.to_owned(),
        })?;
        ensure_ok(resp)
    }

    /// Sends a command and waits up to `io_timeout` for its correlated [`Nt8Response`],
    /// routing any interleaved unsolicited events into the event queue.
    ///
    /// Any transport, timeout, framing, schema, or correlation error immediately resets
    /// [`Self::is_reconciled`] to `false` (fail-closed).
    pub fn call(&mut self, cmd: Nt8Command) -> Result<Nt8Response, Nt8BridgeError> {
        let req_id = format!("req-{:06}", self.next_seq);
        self.next_seq += 1;

        let req = Nt8Request {
            schema_version: SCHEMA_VERSION,
            request_id: req_id.clone(),
            cmd,
        };
        let bytes = encode_frame(&req)?;
        if let Err(err) = self.writer.write_all(&bytes) {
            self.reconciled = false;
            return Err(Nt8BridgeError::Connection {
                reason: format!("write_all failed: {err}"),
            });
        }
        if let Err(err) = self.writer.flush() {
            self.reconciled = false;
            return Err(Nt8BridgeError::Connection {
                reason: format!("flush failed: {err}"),
            });
        }

        let deadline = Instant::now() + self.io_timeout;
        loop {
            if Instant::now() > deadline {
                self.reconciled = false;
                return Err(Nt8BridgeError::Connection {
                    reason: format!("timed out waiting for response to '{req_id}'"),
                });
            }
            let frame = match self.read_next_frame() {
                Ok(f) => f,
                Err(err) => {
                    self.reconciled = false;
                    return Err(err);
                }
            };
            match frame {
                Nt8Frame::Event(ev) => {
                    let _ = self.event_tx.send(ev);
                }
                Nt8Frame::Response(resp) => {
                    if resp.request_id == req_id {
                        return Ok(resp);
                    }
                    self.reconciled = false;
                    return Err(Nt8BridgeError::InvalidFrame {
                        reason: format!(
                            "response correlation mismatch: expected '{req_id}', got '{}'",
                            resp.request_id
                        ),
                    });
                }
            }
        }
    }

    /// Drains all queued unsolicited [`Nt8Event`]s without blocking.
    #[must_use]
    pub fn drain_events(&self) -> Vec<Nt8Event> {
        let mut out = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            out.push(ev);
        }
        out
    }

    /// Returns a reference to the internal unsolicited event receiver.
    #[must_use]
    pub fn events(&self) -> &Receiver<Nt8Event> {
        &self.event_rx
    }

    fn read_next_frame(&mut self) -> Result<Nt8Frame, Nt8BridgeError> {
        let max_read = MAX_FRAME_BYTES.saturating_add(2);
        let mut buf = Vec::new();
        let n = self
            .reader
            .by_ref()
            .take(max_read as u64)
            .read_until(b'\n', &mut buf)
            .map_err(|err| Nt8BridgeError::Connection {
                reason: format!("read_until failed: {err}"),
            })?;
        if n == 0 {
            return Err(Nt8BridgeError::Connection {
                reason: "peer closed TCP connection".to_owned(),
            });
        }
        if buf.len() >= max_read && !buf.ends_with(b"\n") {
            return Err(Nt8BridgeError::FrameTooLarge {
                len: buf.len(),
                max: MAX_FRAME_BYTES,
            });
        }
        decode_incoming_frame(&buf)
    }
}

fn ensure_ok(resp: Nt8Response) -> Result<Nt8Response, Nt8BridgeError> {
    if resp.ok {
        Ok(resp)
    } else {
        Err(Nt8BridgeError::RemoteError {
            reason: resp
                .error
                .unwrap_or_else(|| "unknown remote error".to_owned()),
        })
    }
}

fn parse_ok_data<T: serde::de::DeserializeOwned>(
    resp: Nt8Response,
    context: &str,
) -> Result<T, Nt8BridgeError> {
    let ok_resp = ensure_ok(resp)?;
    let data = ok_resp.data.ok_or_else(|| Nt8BridgeError::InvalidFrame {
        reason: format!("missing data payload in '{context}' response"),
    })?;
    serde_json::from_value(data).map_err(|err| Nt8BridgeError::InvalidFrame {
        reason: format!("invalid '{context}' payload: {err}"),
    })
}
