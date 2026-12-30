#region Using declarations
using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Threading;
using NinjaTrader.Cbi;
using NinjaTrader.Data;
using NinjaTrader.NinjaScript;
using NinjaTrader.NinjaScript.AddOns;
#endregion

// =============================================================================
// ProtoGenNt8Bridge.cs — NinjaTrader 8 Loopback TCP AddOn (Zero External DLLs)
// =============================================================================
// Protocol : schema_version = 1, newline-delimited UTF-8 JSON over 127.0.0.1
// Default  : Port 5559 (override via PROTOGEN_NT8_PORT env var)
// Safety   :
//   - Strictly binds IPAddress.Loopback (127.0.0.1 only; zero LAN exposure)
//   - require_sim = true default interlock (blocks non-Sim/Playback accounts)
//   - Explicit contract symbols only (e.g. MESM26, MNQZ26, MGCG26)
//   - Mandatory OCO Stop-Loss bracket on every entry (submitted on fill using
//     exact filled quantity to prevent orphaned oversized SL/TP orders)
//   - Favorable-only SL ratchets enforced on modify_sl
//   - Thread-safe ConcurrentQueue command dispatch with graceful shutdown
//   - Emits UTC RFC3339 timestamps on all bars, ticks, heartbeats, and fills
//
// IMPORTANT DEPLOYMENT NOTES:
//   1. Copy this file to:
//      Documents\NinjaTrader 8\bin\Custom\AddOns\ProtoGenNt8Bridge.cs
//   2. Open NinjaScript Editor in NT8 and press F5 to compile.
//   3. Validate ALL order/bracket/OCO/flatten behavior on Sim101 FIRST before
//      ever unlocking require_sim on a live/funded account.
//   4. Commission/fee breakdown: NT8 Execution.Commission is reported directly
//      as negative USD cost when provided by the broker feed; exchange/NFA fees
//      not broken out separately by NT8 are reported as "0.00" (verify against
//      your CQG/Tradovate or Rithmic statement).
//   5. Uses only .NET Framework 4.8 / C# 7.3 compatible syntax and zero 3rd-party
//      JSON dependencies (self-contained minimal JSON codec below).
// =============================================================================

namespace NinjaTrader.NinjaScript.AddOns
{
    /// <summary>
    /// Loopback TCP IPC AddOn connecting NinjaTrader 8 to ProtoGen's pg-nt8-bridge crate.
    /// </summary>
    public class ProtoGenNt8Bridge : AddOnBase
    {
        private const int SchemaVersion = 1;
        private const int DefaultListenPort = 5559;
        private const int MaxFrameBytes = 1048576;
        private const int HeartbeatIntervalMs = 5000;

        private static readonly char[] CmeMonthCodes = new[]
        {
            'F', 'G', 'H', 'J', 'K', 'M', 'N', 'Q', 'U', 'V', 'X', 'Z'
        };

        private TcpListener listener;
        private TcpClient activeClient;
        private StreamWriter activeWriter;
        private readonly object writerLock = new object();
        private long activeSessionGen;
        private long currentCommandSessionGen;
        private CancellationTokenSource cts;
        private Thread acceptThread;
        private Thread workerThread;
        private Timer heartbeatTimer;

        private readonly ConcurrentQueue<QueuedCommand> commandQueue = new ConcurrentQueue<QueuedCommand>();
        private readonly AutoResetEvent commandSignal = new AutoResetEvent(false);

        private readonly object stateLock = new object();
        private readonly object bracketLock = new object();
        private Account boundAccount;
        private string boundAccountName = string.Empty;
        private bool requireSimInterlock = true;
        private readonly HashSet<string> seenIdempotencyKeys = new HashSet<string>(StringComparer.Ordinal);
        private readonly HashSet<string> seenExecutionIds = new HashSet<string>(StringComparer.Ordinal);
        private readonly Queue<string> seenExecutionOrder = new Queue<string>();
        private readonly Dictionary<Order, PendingBracket> pendingBracketsByOrder = new Dictionary<Order, PendingBracket>();
        private readonly Dictionary<string, PositionMeta> positionMetaBySymbol = new Dictionary<string, PositionMeta>(StringComparer.OrdinalIgnoreCase);
        private readonly Dictionary<string, PositionMeta> recentlyClosedMetaBySymbol = new Dictionary<string, PositionMeta>(StringComparer.OrdinalIgnoreCase);
        private readonly Dictionary<string, Instrument> subscribedInstruments = new Dictionary<string, Instrument>(StringComparer.OrdinalIgnoreCase);
        private readonly Dictionary<string, BarsRequest> activeBarsRequests = new Dictionary<string, BarsRequest>(StringComparer.OrdinalIgnoreCase);
        private readonly List<Dictionary<string, object>> recentFills = new List<Dictionary<string, object>>();

        private int listenPort = DefaultListenPort;

        private sealed class QueuedCommand
        {
            public long SessionGen;
            public string RequestId;
            public string CommandType;
            public Dictionary<string, object> Payload;
        }

        private sealed class PendingBracket
        {
            public string Symbol;
            public MarketPosition Direction;
            public int RequestedQty;
            public int SubmittedBracketQty;
            public double StopLoss;
            public double TakeProfit;
            public bool HasTakeProfit;
            public string SignalTag;
            public string OcoGroup;
            public Order SlOrder;
            public Order TpOrder;
        }

        private sealed class PositionMeta
        {
            public string PositionId;
            public string SignalTag;
            public DateTime OpenedAtUtc;
            public double ActiveStopLoss;
            public double ActiveTakeProfit;
            public bool HasTakeProfit;
            public double EntryPrice;
            public double RemainingEntryCommissionUsd;
            public int RemainingEntryQty;
            public MarketPosition Direction;
            public string OcoGroup;
            public Order SlOrder;
            public Order TpOrder;
        }

        protected override void OnStateChange()
        {
            if (State == State.SetDefaults)
            {
                Description = "ProtoGen loopback TCP (127.0.0.1) newline-JSON IPC bridge for CME futures.";
                Name = "ProtoGenNt8Bridge";
            }
            else if (State == State.Active)
            {
                string envPort = Environment.GetEnvironmentVariable("PROTOGEN_NT8_PORT");
                int parsedPort;
                if (!string.IsNullOrEmpty(envPort) && int.TryParse(envPort, out parsedPort) && parsedPort > 0 && parsedPort <= 65535)
                {
                    listenPort = parsedPort;
                }

                StartBridge();
            }
            else if (State == State.Terminated)
            {
                StopBridge();
            }
        }

        private void StartBridge()
        {
            cts = new CancellationTokenSource();
            listener = new TcpListener(IPAddress.Loopback, listenPort);
            listener.Start(1);

            workerThread = new Thread(CommandWorkerLoop);
            workerThread.IsBackground = true;
            workerThread.Name = "ProtoGenNt8Worker";
            workerThread.Start();

            acceptThread = new Thread(AcceptLoop);
            acceptThread.IsBackground = true;
            acceptThread.Name = "ProtoGenNt8Accept";
            acceptThread.Start();

            heartbeatTimer = new Timer(OnHeartbeatTimer, null, HeartbeatIntervalMs, HeartbeatIntervalMs);
            Print("ProtoGenNt8Bridge listening on 127.0.0.1:" + listenPort.ToString(CultureInfo.InvariantCulture));
        }

        private void StopBridge()
        {
            try
            {
                if (cts != null)
                {
                    cts.Cancel();
                }
            }
            catch (Exception) { }

            try
            {
                if (heartbeatTimer != null)
                {
                    heartbeatTimer.Dispose();
                    heartbeatTimer = null;
                }
            }
            catch (Exception) { }

            commandSignal.Set();
            DetachAccountHandlers();
            DisposeSubscriptions();
            CloseActiveClient();

            try
            {
                if (listener != null)
                {
                    listener.Stop();
                    listener = null;
                }
            }
            catch (Exception) { }

            try
            {
                if (cts != null)
                {
                    cts.Dispose();
                    cts = null;
                }
            }
            catch (Exception) { }
        }

        private void AcceptLoop()
        {
            CancellationToken token = cts.Token;
            while (!token.IsCancellationRequested)
            {
                TcpClient client = null;
                try
                {
                    client = listener.AcceptTcpClient();
                    IPEndPoint remote = client.Client.RemoteEndPoint as IPEndPoint;
                    if (remote == null || !IPAddress.IsLoopback(remote.Address))
                    {
                        client.Close();
                        continue;
                    }

                    client.NoDelay = true;
                    CloseActiveClient();

                    QueuedCommand stale;
                    while (commandQueue.TryDequeue(out stale)) { }

                    long sessionGen = Interlocked.Increment(ref activeSessionGen);
                    lock (writerLock)
                    {
                        activeClient = client;
                        activeWriter = new StreamWriter(client.GetStream(), new UTF8Encoding(false))
                        {
                            NewLine = "\n",
                            AutoFlush = true
                        };
                    }

                    ReadClientLoop(client, sessionGen, token);
                }
                catch (SocketException)
                {
                    if (token.IsCancellationRequested)
                    {
                        break;
                    }
                }
                catch (ObjectDisposedException)
                {
                    break;
                }
                catch (Exception ex)
                {
                    Print("ProtoGenNt8Bridge accept error: " + ex.Message);
                }
                finally
                {
                    if (client != null)
                    {
                        CloseActiveClient();
                    }
                }
            }
        }

        private void ReadClientLoop(TcpClient client, long sessionGen, CancellationToken token)
        {
            using (NetworkStream stream = client.GetStream())
            using (StreamReader reader = new StreamReader(stream, new UTF8Encoding(false)))
            {
                while (!token.IsCancellationRequested && client.Connected)
                {
                    string line = ReadBoundedLine(reader, MaxFrameBytes);
                    if (line == null)
                    {
                        break;
                    }
                    if (line.Length == 0)
                    {
                        continue;
                    }

                    try
                    {
                        Dictionary<string, object> envelope = MiniJson.ParseObject(line);
                        int schemaVer = GetInt(envelope, "schema_version", -1);
                        string requestId = GetString(envelope, "request_id", string.Empty);
                        if (schemaVer != SchemaVersion)
                        {
                            SendResponseForSession(sessionGen, requestId, false, null, "unsupported schema_version: " + schemaVer.ToString(CultureInfo.InvariantCulture));
                            continue;
                        }

                        Dictionary<string, object> cmdObj = GetObject(envelope, "cmd");
                        if (cmdObj == null)
                        {
                            SendResponseForSession(sessionGen, requestId, false, null, "missing cmd object");
                            continue;
                        }

                        string cmdType = GetString(cmdObj, "type", string.Empty);
                        commandQueue.Enqueue(new QueuedCommand
                        {
                            SessionGen = sessionGen,
                            RequestId = requestId,
                            CommandType = cmdType,
                            Payload = cmdObj
                        });
                        commandSignal.Set();
                    }
                    catch (Exception ex)
                    {
                        // Close immediately on invalid/non-JSON frame to block HTTP-to-TCP request smuggling.
                        SendResponseForSession(sessionGen, string.Empty, false, null, "invalid frame: " + ex.Message);
                        break;
                    }
                }
            }
        }

        private static string ReadBoundedLine(StreamReader reader, int maxBytes)
        {
            StringBuilder sb = new StringBuilder();
            while (true)
            {
                int ch = reader.Read();
                if (ch == -1)
                {
                    return sb.Length > 0 ? sb.ToString() : null;
                }
                if (ch == '\n')
                {
                    return sb.ToString();
                }
                if (ch == '\r')
                {
                    continue;
                }
                if (sb.Length >= maxBytes)
                {
                    throw new InvalidDataException("frame exceeded MAX_FRAME_BYTES");
                }
                sb.Append((char)ch);
            }
        }

        private void CommandWorkerLoop()
        {
            CancellationToken token = cts.Token;
            while (!token.IsCancellationRequested)
            {
                commandSignal.WaitOne(250);
                QueuedCommand item;
                while (!token.IsCancellationRequested && commandQueue.TryDequeue(out item))
                {
                    if (item.SessionGen != Interlocked.Read(ref activeSessionGen))
                    {
                        continue;
                    }
                    Interlocked.Exchange(ref currentCommandSessionGen, item.SessionGen);
                    try
                    {
                        DispatchCommand(item);
                    }
                    catch (Exception ex)
                    {
                        SendResponse(item.RequestId, false, null, ex.Message);
                    }
                }
            }
        }

        private void DispatchCommand(QueuedCommand item)
        {
            switch (item.CommandType)
            {
                case "handshake":
                    HandleHandshake(item.RequestId, item.Payload);
                    break;
                case "reconcile_state":
                    HandleReconcileState(item.RequestId, item.Payload);
                    break;
                case "get_symbol_spec":
                    HandleGetSymbolSpec(item.RequestId, item.Payload);
                    break;
                case "fetch_bars":
                    HandleFetchBars(item.RequestId, item.Payload);
                    break;
                case "submit_entry_bracket":
                    HandleSubmitEntryBracket(item.RequestId, item.Payload);
                    break;
                case "modify_sl":
                    HandleModifySl(item.RequestId, item.Payload);
                    break;
                case "close_position":
                    HandleClosePosition(item.RequestId, item.Payload);
                    break;
                case "flatten_all":
                    HandleFlattenAll(item.RequestId, item.Payload);
                    break;
                default:
                    SendResponse(item.RequestId, false, null, "unknown command type: " + item.CommandType);
                    break;
            }
        }

        private static bool ConstantTimeEquals(string a, string b)
        {
            if (a == null || b == null || a.Length != b.Length)
            {
                return false;
            }
            int diff = 0;
            for (int i = 0; i < a.Length; i++)
            {
                diff |= a[i] ^ b[i];
            }
            return diff == 0;
        }

        private void HandleHandshake(string requestId, Dictionary<string, object> cmd)
        {
            string expectedToken = (Environment.GetEnvironmentVariable("PROTOGEN_BRIDGE_TOKEN") ?? string.Empty).Trim();
            string providedToken = GetString(cmd, "auth_token", string.Empty);
            if (expectedToken.Length < 16 || !ConstantTimeEquals(expectedToken, providedToken))
            {
                SendResponse(requestId, false, null, "NT8 bridge authentication token missing or invalid");
                return;
            }

            string expectedAccount = GetString(cmd, "expected_account", string.Empty);
            bool clientReqSim = GetBool(cmd, "require_sim", true);
            string envSim = Environment.GetEnvironmentVariable("PROTOGEN_NT8_REQUIRE_SIM");
            bool addonForceSim = !string.Equals(envSim, "0", StringComparison.OrdinalIgnoreCase)
                && !string.Equals(envSim, "false", StringComparison.OrdinalIgnoreCase);
            bool effectiveRequireSim = addonForceSim || clientReqSim;

            if (string.IsNullOrEmpty(expectedAccount.Trim()))
            {
                SendResponse(requestId, false, null, "expected_account must be explicitly configured");
                return;
            }

            Account target = FindAccount(expectedAccount);
            if (target == null)
            {
                SendResponse(requestId, false, null, "NT8 account not found: " + expectedAccount);
                return;
            }

            bool isSim = IsSimulationAccount(target);
            if (effectiveRequireSim && !isSim)
            {
                string diagConn = target.Connection != null && target.Connection.Options != null
                    ? target.Connection.Options.Name + " (provider=" + target.Connection.Options.Provider + ")"
                    : "none";
                SendResponse(requestId, false, null, "SIM interlock active: account '" + target.Name + "' is not a simulation account [connection=" + diagConn + "]");
                return;
            }

            lock (stateLock)
            {
                DetachAccountHandlers();
                boundAccount = target;
                boundAccountName = target.Name;
                requireSimInterlock = effectiveRequireSim;
                boundAccount.ExecutionUpdate += OnAccountExecutionUpdate;
                boundAccount.OrderUpdate += OnAccountOrderUpdate;
                boundAccount.PositionUpdate += OnAccountPositionUpdate;
            }

            string connName = target.Connection != null && target.Connection.Options != null
                ? target.Connection.Options.Name
                : "Unknown";

            Dictionary<string, object> ack = new Dictionary<string, object>
            {
                { "account_name", target.Name },
                { "is_sim", isSim },
                { "connection_name", connName },
                { "currency", target.Denomination.ToString().ToUpperInvariant() },
                { "balance", FormatMoney(target.Get(AccountItem.CashValue, Currency.UsDollar)) },
                { "equity", FormatMoney(target.Get(AccountItem.NetLiquidation, Currency.UsDollar)) },
                { "protocol_version", SchemaVersion },
                { "timestamp_utc", FormatUtc(DateTime.UtcNow) },
                { "auth_token", expectedToken }
            };
            SendResponse(requestId, true, ack, null);
        }

        private void HandleReconcileState(string requestId, Dictionary<string, object> cmd)
        {
            Account account = GetBoundAccountOrFail();
            int lookbackDays = GetInt(cmd, "lookback_days", 7);
            DateTime cutoffUtc = DateTime.UtcNow.AddDays(-Math.Max(1, lookbackDays));

            List<object> positionsOut = new List<object>();
            lock (account.Positions)
            {
                foreach (Position pos in account.Positions)
                {
                    if (pos == null || pos.MarketPosition == MarketPosition.Flat || pos.Quantity <= 0)
                    {
                        continue;
                    }

                    string sym = pos.Instrument != null ? pos.Instrument.FullName : string.Empty;
                    string compactSym = ToCompactContractSymbol(pos.Instrument);
                    double slPrice = FindWorkingStopLossPrice(account, pos.Instrument);
                    double tpPrice = FindWorkingTakeProfitPrice(account, pos.Instrument);

                    PositionMeta meta = null;
                    lock (stateLock)
                    {
                        positionMetaBySymbol.TryGetValue(compactSym, out meta);
                    }

                    string signalTag = meta != null ? meta.SignalTag : string.Empty;
                    bool isManual = string.IsNullOrEmpty(signalTag);
                    string posId = meta != null ? meta.PositionId : ("nt8-" + compactSym);
                    DateTime openedAt = meta != null ? meta.OpenedAtUtc : DateTime.UtcNow;

                    double unrealized = pos.GetUnrealizedProfitLoss(PerformanceUnit.Currency, pos.AveragePrice);
                    double lastPrice = pos.Instrument != null && pos.Instrument.MarketData != null && pos.Instrument.MarketData.Last != null
                        ? pos.Instrument.MarketData.Last.Price
                        : pos.AveragePrice;
                    if (lastPrice > 0)
                    {
                        unrealized = pos.GetUnrealizedProfitLoss(PerformanceUnit.Currency, lastPrice);
                    }

                    Dictionary<string, object> posObj = new Dictionary<string, object>
                    {
                        { "position_id", posId },
                        { "symbol", compactSym.Length > 0 ? compactSym : sym },
                        { "direction", pos.MarketPosition == MarketPosition.Long ? "long" : "short" },
                        { "quantity", pos.Quantity },
                        { "open_price", FormatDecimal(pos.AveragePrice) },
                        { "stop_loss", FormatDecimal(slPrice) },
                        { "take_profit", tpPrice > 0 ? (object)FormatDecimal(tpPrice) : null },
                        { "opened_at_utc", FormatUtc(openedAt) },
                        { "signal_tag", signalTag },
                        { "correlation_group", InferCorrelationGroup(pos.Instrument) },
                        { "micro_equivalent_count", InferMicroEquivalentWeight(pos.Instrument) * pos.Quantity },
                        { "manual", isManual },
                        { "unrealized_pnl_usd", FormatMoney(unrealized) }
                    };
                    positionsOut.Add(posObj);
                }
            }

            List<object> fillsOut = new List<object>();
            lock (stateLock)
            {
                foreach (Dictionary<string, object> fill in recentFills)
                {
                    DateTime closedAt;
                    string rawTs = GetString(fill, "closed_at_utc", string.Empty);
                    if (DateTime.TryParse(rawTs, CultureInfo.InvariantCulture, DateTimeStyles.AdjustToUniversal | DateTimeStyles.AssumeUniversal, out closedAt))
                    {
                        if (closedAt >= cutoffUtc)
                        {
                            fillsOut.Add(fill);
                        }
                    }
                }
            }

            Dictionary<string, object> snap = new Dictionary<string, object>
            {
                { "account_name", account.Name },
                { "balance", FormatMoney(account.Get(AccountItem.CashValue, Currency.UsDollar)) },
                { "equity", FormatMoney(account.Get(AccountItem.NetLiquidation, Currency.UsDollar)) },
                { "positions", positionsOut },
                { "fills", fillsOut },
                { "timestamp_utc", FormatUtc(DateTime.UtcNow) }
            };
            SendResponse(requestId, true, snap, null);
        }

        private void HandleGetSymbolSpec(string requestId, Dictionary<string, object> cmd)
        {
            string symbol = GetString(cmd, "symbol", string.Empty);
            ValidateExplicitContractSymbol(symbol);
            Instrument instrument = GetAndSubscribeInstrument(symbol);

            double tickSize = instrument.MasterInstrument.TickSize;
            double pointValue = instrument.MasterInstrument.PointValue;
            double tickValue = tickSize * pointValue;

            double bid = instrument.MarketData != null && instrument.MarketData.Bid != null ? instrument.MarketData.Bid.Price : 0;
            double ask = instrument.MarketData != null && instrument.MarketData.Ask != null ? instrument.MarketData.Ask.Price : 0;

            Dictionary<string, object> spec = new Dictionary<string, object>
            {
                { "symbol", symbol },
                { "root_symbol", instrument.MasterInstrument.Name },
                { "exchange", instrument.Exchange.ToString() },
                { "tick_size", FormatDecimal(tickSize) },
                { "tick_value_usd", FormatMoney(tickValue) },
                { "point_value_usd", FormatMoney(pointValue) },
                { "micro_equivalent_weight", InferMicroEquivalentWeight(instrument) },
                { "bid", FormatDecimal(bid) },
                { "ask", FormatDecimal(ask) }
            };
            SendResponse(requestId, true, spec, null);
        }

        private void HandleFetchBars(string requestId, Dictionary<string, object> cmd)
        {
            string symbol = GetString(cmd, "symbol", string.Empty);
            string timeframe = GetString(cmd, "timeframe", "M5");
            int count = GetInt(cmd, "count", 200);
            ValidateExplicitContractSymbol(symbol);
            if (count <= 0 || count > 5000)
            {
                throw new InvalidOperationException("bar count must be in 1..5000");
            }

            int minutes = ParseTimeframeMinutes(timeframe);
            Instrument instrument = GetAndSubscribeInstrument(symbol);

            BarsRequest barsReq = new BarsRequest(instrument, count);
            barsReq.BarsPeriod = new BarsPeriod
            {
                BarsPeriodType = BarsPeriodType.Minute,
                Value = minutes
            };

            ManualResetEvent done = new ManualResetEvent(false);
            string errMsg = null;
            List<object> barsOut = new List<object>();

            barsReq.Request(new Action<BarsRequest, ErrorCode, string>((req, errorCode, errorMessage) =>
            {
                try
                {
                    if (errorCode != ErrorCode.NoError)
                    {
                        errMsg = errorMessage;
                        return;
                    }
                    // Exclude the currently forming last bar (strict closed bars only).
                    int total = req.Bars != null ? req.Bars.Count : 0;
                    int closedCount = Math.Max(0, total - 1);
                    for (int i = 0; i < closedCount; i++)
                    {
                        DateTime barUtc = DateTime.SpecifyKind(req.Bars.GetTime(i), DateTimeKind.Local).ToUniversalTime();
                        Dictionary<string, object> b = new Dictionary<string, object>
                        {
                            { "symbol", symbol },
                            { "timeframe", timeframe },
                            { "timestamp_utc", FormatUtc(barUtc) },
                            { "open", FormatDecimal(req.Bars.GetOpen(i)) },
                            { "high", FormatDecimal(req.Bars.GetHigh(i)) },
                            { "low", FormatDecimal(req.Bars.GetLow(i)) },
                            { "close", FormatDecimal(req.Bars.GetClose(i)) },
                            { "volume", req.Bars.GetVolume(i) }
                        };
                        barsOut.Add(b);
                    }
                }
                catch (Exception ex)
                {
                    errMsg = ex.Message;
                }
                finally
                {
                    done.Set();
                }
            }));

            bool completed = done.WaitOne(10000);
            barsReq.Dispose();
            done.Dispose();

            if (!completed)
            {
                throw new TimeoutException("fetch_bars timed out for " + symbol);
            }
            if (errMsg != null)
            {
                throw new InvalidOperationException("fetch_bars failed: " + errMsg);
            }
            SendResponse(requestId, true, barsOut, null);
        }

        private void HandleSubmitEntryBracket(string requestId, Dictionary<string, object> cmd)
        {
            Account account = GetBoundAccountOrFail();
            if (requireSimInterlock && !IsSimulationAccount(account))
            {
                throw new InvalidOperationException("SIM interlock blocked order submission on non-SIM account");
            }

            string idempotencyKey = GetString(cmd, "idempotency_key", string.Empty);
            string symbol = GetString(cmd, "symbol", string.Empty);
            string dirStr = GetString(cmd, "direction", string.Empty);
            int quantity = GetInt(cmd, "quantity", 0);
            double refPrice = GetDouble(cmd, "reference_price", 0);
            double stopLoss = GetDouble(cmd, "stop_loss", 0);
            bool hasTp = cmd.ContainsKey("take_profit") && cmd["take_profit"] != null;
            double takeProfit = hasTp ? GetDouble(cmd, "take_profit", 0) : 0;
            string signalTag = GetString(cmd, "signal_tag", string.Empty);
            string ocoGroup = GetString(cmd, "oco_group", string.Empty);

            ValidateExplicitContractSymbol(symbol);
            if (string.IsNullOrEmpty(idempotencyKey.Trim()))
            {
                throw new InvalidOperationException("idempotency_key must not be empty");
            }
            if (string.IsNullOrEmpty(signalTag.Trim()) || string.Equals(signalTag, "manual", StringComparison.OrdinalIgnoreCase))
            {
                throw new InvalidOperationException("invalid signal_tag");
            }
            if (string.IsNullOrEmpty(ocoGroup.Trim()))
            {
                throw new InvalidOperationException("oco_group is required for mandatory OCO bracket");
            }
            if (quantity < 1)
            {
                throw new InvalidOperationException("quantity must be integer >= 1");
            }
            if (stopLoss <= 0 || refPrice <= 0)
            {
                throw new InvalidOperationException("mandatory broker-side stop_loss and reference_price must be > 0");
            }

            bool isLong = string.Equals(dirStr, "long", StringComparison.OrdinalIgnoreCase);
            bool isShort = string.Equals(dirStr, "short", StringComparison.OrdinalIgnoreCase);
            if (!isLong && !isShort)
            {
                throw new InvalidOperationException("invalid direction: " + dirStr);
            }
            if (isLong && stopLoss >= refPrice)
            {
                throw new InvalidOperationException("long stop_loss must be below reference_price");
            }
            if (isShort && stopLoss <= refPrice)
            {
                throw new InvalidOperationException("short stop_loss must be above reference_price");
            }
            if (hasTp && ((isLong && takeProfit <= refPrice) || (isShort && takeProfit >= refPrice)))
            {
                throw new InvalidOperationException("take_profit is on the wrong side of reference_price");
            }

            lock (stateLock)
            {
                if (seenIdempotencyKeys.Contains(idempotencyKey))
                {
                    throw new InvalidOperationException("duplicate idempotency_key rejected: " + idempotencyKey);
                }
                seenIdempotencyKeys.Add(idempotencyKey);
            }

            Instrument instrument = GetAndSubscribeInstrument(symbol);
            OrderAction entryAction = isLong ? OrderAction.Buy : OrderAction.SellShort;

            Order entryOrder = account.CreateOrder(
                instrument,
                entryAction,
                OrderType.Market,
                OrderEntry.Automated,
                TimeInForce.Day,
                quantity,
                0,
                0,
                string.Empty,
                signalTag,
                NinjaTrader.Core.Globals.MaxDate,
                null);

            PendingBracket pending = new PendingBracket
            {
                Symbol = symbol,
                Direction = isLong ? MarketPosition.Long : MarketPosition.Short,
                RequestedQty = quantity,
                SubmittedBracketQty = 0,
                StopLoss = instrument.MasterInstrument.RoundToTickSize(stopLoss),
                TakeProfit = hasTp ? instrument.MasterInstrument.RoundToTickSize(takeProfit) : 0,
                HasTakeProfit = hasTp,
                SignalTag = signalTag,
                OcoGroup = ocoGroup
            };

            lock (stateLock)
            {
                pendingBracketsByOrder[entryOrder] = pending;
            }

            try
            {
                account.Submit(new[] { entryOrder });
            }
            catch
            {
                lock (stateLock)
                {
                    pendingBracketsByOrder.Remove(entryOrder);
                }
                throw;
            }

            Dictionary<string, object> result = new Dictionary<string, object>
            {
                { "order_id", !string.IsNullOrEmpty(entryOrder.OrderId) ? entryOrder.OrderId : ocoGroup },
                { "symbol", symbol },
                { "quantity", quantity },
                { "oco_group", ocoGroup }
            };
            SendResponse(requestId, true, result, null);
        }

        private void HandleModifySl(string requestId, Dictionary<string, object> cmd)
        {
            Account account = GetBoundAccountOrFail();
            string symbol = GetString(cmd, "symbol", string.Empty);
            string signalTag = GetString(cmd, "signal_tag", string.Empty);
            string dirStr = GetString(cmd, "direction", string.Empty);
            double newSl = GetDouble(cmd, "new_stop_loss", 0);

            ValidateExplicitContractSymbol(symbol);
            if (newSl <= 0)
            {
                throw new InvalidOperationException("removing broker-side Stop-Loss is forbidden");
            }

            bool isLong = string.Equals(dirStr, "long", StringComparison.OrdinalIgnoreCase);
            bool isShort = string.Equals(dirStr, "short", StringComparison.OrdinalIgnoreCase);
            if (!isLong && !isShort)
            {
                throw new InvalidOperationException("invalid direction: " + dirStr);
            }

            Instrument instrument = GetAndSubscribeInstrument(symbol);
            double roundedSl = instrument.MasterInstrument.RoundToTickSize(newSl);
            Order slOrder = FindWorkingStopLossOrder(account, instrument, signalTag);
            if (slOrder == null)
            {
                throw new InvalidOperationException("no active StopMarket order found for " + symbol);
            }

            // Always enforce favorable-only ratchet against the LIVE broker StopPrice (never caller input).
            double liveSl = slOrder.StopPrice;
            if (liveSl > 0)
            {
                if ((isLong && roundedSl < liveSl) || (isShort && roundedSl > liveSl))
                {
                    throw new InvalidOperationException("favorable-only SL ratchet rejected widening live SL");
                }
            }

            slOrder.StopPriceChanged = roundedSl;
            account.Change(new[] { slOrder });

            lock (stateLock)
            {
                PositionMeta meta;
                if (positionMetaBySymbol.TryGetValue(symbol, out meta))
                {
                    meta.ActiveStopLoss = roundedSl;
                }
            }

            Dictionary<string, object> res = new Dictionary<string, object>
            {
                { "updated", true },
                { "symbol", symbol },
                { "new_stop_loss", FormatDecimal(roundedSl) }
            };
            SendResponse(requestId, true, res, null);
        }

        private void HandleClosePosition(string requestId, Dictionary<string, object> cmd)
        {
            Account account = GetBoundAccountOrFail();
            string symbol = GetString(cmd, "symbol", string.Empty);
            string signalTag = GetString(cmd, "signal_tag", string.Empty);
            bool emergencyFlatten = GetBool(cmd, "emergency_flatten", false);

            ValidateExplicitContractSymbol(symbol);
            Instrument instrument = GetAndSubscribeInstrument(symbol);

            if (!emergencyFlatten)
            {
                lock (stateLock)
                {
                    PositionMeta meta;
                    if (!positionMetaBySymbol.TryGetValue(symbol, out meta) || string.IsNullOrEmpty(meta.SignalTag))
                    {
                        throw new InvalidOperationException("refusing non-emergency close on unmanaged/manual position: " + symbol);
                    }
                    if (!string.Equals(meta.SignalTag, signalTag, StringComparison.Ordinal))
                    {
                        throw new InvalidOperationException("signal_tag mismatch for non-emergency close");
                    }
                }
            }

            CancelWorkingOrdersForInstrument(account, instrument);
            account.Flatten(new[] { instrument });

            Dictionary<string, object> res = new Dictionary<string, object>
            {
                { "closed", true },
                { "symbol", symbol }
            };
            SendResponse(requestId, true, res, null);
        }

        private void HandleFlattenAll(string requestId, Dictionary<string, object> cmd)
        {
            Account account = GetBoundAccountOrFail();
            string reason = GetString(cmd, "reason", "flatten_all");

            List<Instrument> toFlatten = new List<Instrument>();
            List<Order> toCancel = new List<Order>();
            lock (account.Orders)
            {
                foreach (Order ord in account.Orders)
                {
                    if (ord != null && IsActiveWorkingOrder(ord.OrderState))
                    {
                        toCancel.Add(ord);
                    }
                }
            }
            if (toCancel.Count > 0)
            {
                account.Cancel(toCancel);
            }

            lock (account.Positions)
            {
                foreach (Position pos in account.Positions)
                {
                    if (pos != null && pos.MarketPosition != MarketPosition.Flat && pos.Instrument != null)
                    {
                        toFlatten.Add(pos.Instrument);
                    }
                }
            }

            if (toFlatten.Count > 0)
            {
                account.Flatten(toFlatten);
            }

            Print("ProtoGenNt8Bridge flatten_all executed. reason=" + reason);

            Dictionary<string, object> res = new Dictionary<string, object>
            {
                { "flattened", true },
                { "reason", reason },
                { "instruments_count", toFlatten.Count }
            };
            SendResponse(requestId, true, res, null);
        }

        private void OnAccountExecutionUpdate(object sender, ExecutionEventArgs e)
        {
            try
            {
                if (e == null || e.Execution == null || e.Execution.Order == null)
                {
                    return;
                }

                Execution exec = e.Execution;
                Order ord = exec.Order;
                string symbol = ToCompactContractSymbol(exec.Instrument);

                if (!string.IsNullOrEmpty(exec.ExecutionId))
                {
                    lock (stateLock)
                    {
                        if (!seenExecutionIds.Add(exec.ExecutionId))
                        {
                            return;
                        }
                        seenExecutionOrder.Enqueue(exec.ExecutionId);
                        while (seenExecutionOrder.Count > 2000)
                        {
                            seenExecutionIds.Remove(seenExecutionOrder.Dequeue());
                        }
                    }
                }

                // Snapshot boundAccount and pending bracket under stateLock.
                Account acct = null;
                PendingBracket pending = null;
                lock (stateLock)
                {
                    acct = boundAccount;
                    pendingBracketsByOrder.TryGetValue(ord, out pending);
                }

                if (pending != null && acct != null && ord.Filled > pending.SubmittedBracketQty)
                {
                    int targetQty = ord.Filled;
                    lock (bracketLock)
                    {
                        if (targetQty > pending.SubmittedBracketQty)
                        {
                            try
                            {
                                SubmitOrResizeOcoBracket(acct, exec.Instrument, pending, targetQty);
                            }
                            catch (Exception slEx)
                            {
                                // CRITICAL FAIL-SAFE: Never leave a naked position on SL submission failure!
                                Print("ProtoGenNt8Bridge CRITICAL SL attach failed — flattening " + symbol + ": " + slEx.Message);
                                try { acct.Flatten(new[] { exec.Instrument }); } catch { }
                                SendEvent(new Dictionary<string, object>
                                {
                                    { "type", "alert" },
                                    { "severity", "critical" },
                                    { "symbol", symbol },
                                    { "message", "SL bracket attach failed; emergency flatten triggered: " + slEx.Message }
                                });
                                return;
                            }
                        }
                    }
                    lock (stateLock)
                    {
                        PositionMeta existingMeta;
                        if (positionMetaBySymbol.TryGetValue(symbol, out existingMeta))
                        {
                            int prevQty = Math.Max(0, targetQty - exec.Quantity);
                            double totalQty = prevQty + exec.Quantity;
                            if (totalQty > 0)
                            {
                                existingMeta.EntryPrice = ((existingMeta.EntryPrice * prevQty) + (exec.Price * exec.Quantity)) / totalQty;
                            }
                            existingMeta.SlOrder = pending.SlOrder;
                            existingMeta.TpOrder = pending.TpOrder;
                            existingMeta.RemainingEntryCommissionUsd += -Math.Abs(exec.Commission);
                            existingMeta.RemainingEntryQty += exec.Quantity;
                        }
                        else
                        {
                            positionMetaBySymbol[symbol] = new PositionMeta
                            {
                                PositionId = "nt8-" + (!string.IsNullOrEmpty(ord.OrderId) ? ord.OrderId : pending.OcoGroup),
                                SignalTag = pending.SignalTag,
                                OpenedAtUtc = DateTime.SpecifyKind(exec.Time, DateTimeKind.Local).ToUniversalTime(),
                                ActiveStopLoss = pending.StopLoss,
                                ActiveTakeProfit = pending.TakeProfit,
                                HasTakeProfit = pending.HasTakeProfit,
                                EntryPrice = exec.Price,
                                RemainingEntryCommissionUsd = -Math.Abs(exec.Commission),
                                RemainingEntryQty = exec.Quantity,
                                Direction = pending.Direction,
                                OcoGroup = pending.OcoGroup,
                                SlOrder = pending.SlOrder,
                                TpOrder = pending.TpOrder
                            };
                        }
                    }
                }

                // Emit execution_fill event for reporting and Lucid <=5s microscalping ledger.
                if (exec.IsExit || exec.IsExitStrategy || IsClosingOrder(ord.OrderAction))
                {
                    DateTime closedAtUtc = DateTime.SpecifyKind(exec.Time, DateTimeKind.Local).ToUniversalTime();
                    DateTime openedAtUtc = closedAtUtc;
                    string signalTag = ord.Name ?? string.Empty;
                    string posId = "nt8-" + symbol;
                    double grossPnlUsd = 0;
                    double allocatedEntryCommUsd = 0;

                    lock (stateLock)
                    {
                        PositionMeta meta;
                        if (!positionMetaBySymbol.TryGetValue(symbol, out meta))
                        {
                            recentlyClosedMetaBySymbol.TryGetValue(symbol, out meta);
                        }
                        if (meta != null)
                        {
                            openedAtUtc = meta.OpenedAtUtc;
                            signalTag = meta.SignalTag;
                            posId = meta.PositionId;
                            if (exec.Instrument != null && meta.EntryPrice > 0)
                            {
                                double dirSign = meta.Direction == MarketPosition.Long ? 1.0 : -1.0;
                                grossPnlUsd = (exec.Price - meta.EntryPrice) * dirSign * exec.Quantity * exec.Instrument.MasterInstrument.PointValue;
                            }
                            if (meta.RemainingEntryQty > 0 && exec.Quantity > 0)
                            {
                                int usedQty = Math.Min(exec.Quantity, meta.RemainingEntryQty);
                                allocatedEntryCommUsd = meta.RemainingEntryCommissionUsd * ((double)usedQty / (double)meta.RemainingEntryQty);
                                meta.RemainingEntryCommissionUsd -= allocatedEntryCommUsd;
                                meta.RemainingEntryQty -= usedQty;
                            }
                        }
                    }

                    long holdSecs = Math.Max(0L, (long)(closedAtUtc - openedAtUtc).TotalSeconds);
                    // Include prorated entry-side commission + this exit execution's commission.
                    double commissionUsd = allocatedEntryCommUsd - Math.Abs(exec.Commission);
                    // NT8 Execution.Commission is reported directly; separate exchange/NFA fee
                    // breakdown is feed-dependent and defaults to 0.00 when bundled by broker.
                    double feesUsd = 0.0;

                    Dictionary<string, object> fillPayload = new Dictionary<string, object>
                    {
                        { "type", "execution_fill" },
                        { "fill_id", exec.ExecutionId ?? Guid.NewGuid().ToString("N") },
                        { "position_id", posId },
                        { "symbol", symbol },
                        { "signal_tag", signalTag },
                        { "direction", ord.OrderAction == OrderAction.Sell || ord.OrderAction == OrderAction.SellShort ? "long" : "short" },
                        { "quantity", exec.Quantity },
                        { "price", FormatDecimal(exec.Price) },
                        { "opened_at_utc", FormatUtc(openedAtUtc) },
                        { "closed_at_utc", FormatUtc(closedAtUtc) },
                        { "hold_duration_secs", holdSecs },
                        { "gross_pnl_usd", FormatMoney(grossPnlUsd) },
                        { "commission_usd", FormatMoney(commissionUsd) },
                        { "fees_usd", FormatMoney(feesUsd) }
                    };

                    lock (stateLock)
                    {
                        recentFills.Add(fillPayload);
                        if (recentFills.Count > 500)
                        {
                            recentFills.RemoveAt(0);
                        }
                    }

                    SendEvent(fillPayload);
                }
            }
            catch (Exception ex)
            {
                Print("ProtoGenNt8Bridge ExecutionUpdate error: " + ex.Message);
            }
        }

        private void SubmitOrResizeOcoBracket(Account account, Instrument instrument, PendingBracket pending, int qty)
        {
            if (account == null || instrument == null || qty < 1)
            {
                return;
            }

            if (pending.SlOrder == null)
            {
                OrderAction exitAction = pending.Direction == MarketPosition.Long ? OrderAction.Sell : OrderAction.BuyToCover;
                List<Order> bracket = new List<Order>();

                Order slOrder = account.CreateOrder(
                    instrument,
                    exitAction,
                    OrderType.StopMarket,
                    OrderEntry.Automated,
                    TimeInForce.Day,
                    qty,
                    0,
                    pending.StopLoss,
                    pending.OcoGroup,
                    pending.SignalTag + "_SL",
                    NinjaTrader.Core.Globals.MaxDate,
                    null);
                bracket.Add(slOrder);

                Order tpOrder = null;
                if (pending.HasTakeProfit && pending.TakeProfit > 0)
                {
                    tpOrder = account.CreateOrder(
                        instrument,
                        exitAction,
                        OrderType.Limit,
                        OrderEntry.Automated,
                        TimeInForce.Day,
                        qty,
                        pending.TakeProfit,
                        0,
                        pending.OcoGroup,
                        pending.SignalTag + "_TP",
                        NinjaTrader.Core.Globals.MaxDate,
                        null);
                    bracket.Add(tpOrder);
                }

                // Submit FIRST; only commit order references and SubmittedBracketQty after Submit succeeds.
                account.Submit(bracket);
                pending.SlOrder = slOrder;
                pending.TpOrder = tpOrder;
                pending.SubmittedBracketQty = qty;
            }
            else
            {
                pending.SlOrder.QuantityChanged = qty;
                List<Order> changes = new List<Order> { pending.SlOrder };
                if (pending.TpOrder != null)
                {
                    pending.TpOrder.QuantityChanged = qty;
                    changes.Add(pending.TpOrder);
                }
                pending.SubmittedBracketQty = qty;
                account.Change(changes);
            }
        }

        private void OnAccountOrderUpdate(object sender, OrderEventArgs e)
        {
            if (e == null || e.Order == null)
            {
                return;
            }
            if (e.OrderState == OrderState.Rejected || e.OrderState == OrderState.Cancelled)
            {
                lock (stateLock)
                {
                    if (pendingBracketsByOrder.ContainsKey(e.Order) && e.Order.Filled == 0)
                    {
                        pendingBracketsByOrder.Remove(e.Order);
                    }
                }
                // If a protective SL order rejects/cancels while position is open, flatten immediately!
                if (e.Order.OrderType == OrderType.StopMarket && (e.Order.Name ?? string.Empty).EndsWith("_SL", StringComparison.Ordinal))
                {
                    Account acct = null;
                    lock (stateLock) { acct = boundAccount; }
                    if (acct != null && e.Order.Instrument != null)
                    {
                        Print("ProtoGenNt8Bridge CRITICAL: protective SL rejected/cancelled for " + e.Order.Instrument.FullName);
                        if (e.OrderState == OrderState.Rejected)
                        {
                            try { acct.Flatten(new[] { e.Order.Instrument }); } catch { }
                            SendEvent(new Dictionary<string, object>
                            {
                                { "type", "alert" },
                                { "severity", "critical" },
                                { "symbol", ToCompactContractSymbol(e.Order.Instrument) },
                                { "message", "protective SL rejected; emergency flatten triggered" }
                            });
                        }
                    }
                }
            }
        }

        private void OnAccountPositionUpdate(object sender, PositionEventArgs e)
        {
            if (e == null || e.Position == null)
            {
                return;
            }
            if (e.Position.MarketPosition == MarketPosition.Flat)
            {
                string compactSym = ToCompactContractSymbol(e.Position.Instrument);
                lock (stateLock)
                {
                    PositionMeta meta;
                    if (positionMetaBySymbol.TryGetValue(compactSym, out meta))
                    {
                        // Retain metadata briefly so out-of-order ExecutionUpdate still computes exact hold time & PnL.
                        recentlyClosedMetaBySymbol[compactSym] = meta;
                        positionMetaBySymbol.Remove(compactSym);
                    }
                }
            }
        }

        private void OnHeartbeatTimer(object state)
        {
            try
            {
                Account account;
                lock (stateLock)
                {
                    account = boundAccount;
                }
                if (account == null)
                {
                    return;
                }

                int posCount = 0;
                lock (account.Positions)
                {
                    foreach (Position pos in account.Positions)
                    {
                        if (pos != null && pos.MarketPosition != MarketPosition.Flat && pos.Quantity > 0)
                        {
                            posCount++;
                        }
                    }
                }

                Dictionary<string, object> hb = new Dictionary<string, object>
                {
                    { "type", "heartbeat" },
                    { "account_name", account.Name },
                    { "balance", FormatMoney(account.Get(AccountItem.CashValue, Currency.UsDollar)) },
                    { "equity", FormatMoney(account.Get(AccountItem.NetLiquidation, Currency.UsDollar)) },
                    { "positions_count", posCount },
                    { "timestamp_utc", FormatUtc(DateTime.UtcNow) }
                };
                SendEvent(hb);
            }
            catch (Exception)
            {
                // Never allow an unhandled exception on a ThreadPool timer callback to crash NT8.
            }
        }

        private Instrument GetAndSubscribeInstrument(string explicitContractSymbol)
        {
            lock (stateLock)
            {
                Instrument existing;
                if (subscribedInstruments.TryGetValue(explicitContractSymbol, out existing))
                {
                    return existing;
                }
            }

            string nt8Name = ToNt8InstrumentName(explicitContractSymbol);
            Instrument instrument = Instrument.GetInstrument(nt8Name);
            if (instrument == null)
            {
                throw new InvalidOperationException("NT8 instrument not found: " + explicitContractSymbol + " (" + nt8Name + ")");
            }

            lock (stateLock)
            {
                subscribedInstruments[explicitContractSymbol] = instrument;
            }
            return instrument;
        }

        private static Account FindAccount(string accountName)
        {
            lock (Account.All)
            {
                foreach (Account acct in Account.All)
                {
                    if (acct != null && string.Equals(acct.Name, accountName, StringComparison.Ordinal))
                    {
                        return acct;
                    }
                }
            }
            return null;
        }

        private Account GetBoundAccountOrFail()
        {
            lock (stateLock)
            {
                if (boundAccount == null)
                {
                    throw new InvalidOperationException("handshake must succeed before executing commands");
                }
                return boundAccount;
            }
        }

        private static bool IsSimulationAccount(Account account)
        {
            if (account == null || account.Connection == null || account.Connection.Options == null)
            {
                return false;
            }
            Provider p = account.Connection.Options.Provider;
            if (p == Provider.Simulator || p == Provider.Playback)
            {
                return true;
            }
            // NinjaTrader 8's built-in local "Simulation" connection may report a non-Simulator
            // Provider enum value depending on version/feed; restrict fallback strictly to Sim101.
            return string.Equals(account.Name, "Sim101", StringComparison.OrdinalIgnoreCase)
                && string.Equals(account.Connection.Options.Name, "Simulation", StringComparison.OrdinalIgnoreCase);
        }

        private static void ValidateExplicitContractSymbol(string symbol)
        {
            if (string.IsNullOrEmpty(symbol) || symbol.Length < 4 || symbol.Length > 7)
            {
                throw new InvalidOperationException("explicit contract symbol required (e.g. MESM26)");
            }
            char y1 = symbol[symbol.Length - 2];
            char y2 = symbol[symbol.Length - 1];
            char month = symbol[symbol.Length - 3];
            if (!char.IsDigit(y1) || !char.IsDigit(y2))
            {
                throw new InvalidOperationException("contract symbol must end with 2-digit year: " + symbol);
            }
            if (Array.IndexOf(CmeMonthCodes, month) < 0)
            {
                throw new InvalidOperationException("invalid CME month code in contract symbol: " + symbol);
            }
            string root = symbol.Substring(0, symbol.Length - 3);
            bool hasLetter = false;
            for (int i = 0; i < root.Length; i++)
            {
                char c = root[i];
                if (c >= 'A' && c <= 'Z')
                {
                    hasLetter = true;
                }
                else if (!(c >= '0' && c <= '9'))
                {
                    throw new InvalidOperationException("contract root must be uppercase ASCII alphanumeric: " + symbol);
                }
            }
            if (!hasLetter)
            {
                throw new InvalidOperationException("contract root must contain at least one letter: " + symbol);
            }
        }

        // Converts compact CME ticker (e.g. "MESM26") to NT8 naming (e.g. "MES 06-26").
        private static string ToNt8InstrumentName(string compact)
        {
            int monthIdx = Array.IndexOf(CmeMonthCodes, compact[compact.Length - 3]);
            int monthNum = monthIdx + 1;
            string root = compact.Substring(0, compact.Length - 3);
            string yy = compact.Substring(compact.Length - 2, 2);
            return root + " " + monthNum.ToString("D2", CultureInfo.InvariantCulture) + "-" + yy;
        }

        // Converts NT8 instrument (e.g. "MES 06-26") back to compact CME ticker (e.g. "MESM26").
        private static string ToCompactContractSymbol(Instrument instrument)
        {
            if (instrument == null)
            {
                return string.Empty;
            }
            string root = instrument.MasterInstrument.Name;
            if (instrument.Expiry == DateTime.MinValue || instrument.Expiry.Month < 1 || instrument.Expiry.Month > 12)
            {
                return root;
            }
            char monthCode = CmeMonthCodes[instrument.Expiry.Month - 1];
            string yy = (instrument.Expiry.Year % 100).ToString("D2", CultureInfo.InvariantCulture);
            return root + monthCode + yy;
        }

        private static string InferCorrelationGroup(Instrument instrument)
        {
            if (instrument == null)
            {
                return "other";
            }
            string root = instrument.MasterInstrument.Name.ToUpperInvariant();
            if (root == "MES" || root == "ES" || root == "MNQ" || root == "NQ" || root == "MYM" || root == "YM" || root == "M2K" || root == "RTY")
            {
                return "us_equity_index";
            }
            if (root == "MGC" || root == "GC" || root == "MSI" || root == "SI" || root == "SIL" || root == "HG")
            {
                return "metals";
            }
            if (root == "MCL" || root == "CL" || root == "NG" || root == "MNG")
            {
                return "energy";
            }
            return "other";
        }

        private static int InferMicroEquivalentWeight(Instrument instrument)
        {
            if (instrument == null)
            {
                return 1;
            }
            string root = instrument.MasterInstrument.Name.ToUpperInvariant();
            if (root == "ES" || root == "NQ" || root == "GC" || root == "YM" || root == "RTY" || root == "CL" || root == "SI")
            {
                return 10;
            }
            return 1;
        }

        private static int ParseTimeframeMinutes(string timeframe)
        {
            switch (timeframe.ToUpperInvariant())
            {
                case "M1": return 1;
                case "M5": return 5;
                case "M15": return 15;
                case "M30": return 30;
                case "H1": return 60;
                default: throw new InvalidOperationException("unsupported timeframe: " + timeframe);
            }
        }

        private static bool IsActiveWorkingOrder(OrderState s)
        {
            return s == OrderState.Working
                || s == OrderState.Accepted
                || s == OrderState.Submitted
                || s == OrderState.TriggerPending
                || s == OrderState.ChangePending
                || s == OrderState.ChangeSubmitted
                || s == OrderState.PartFilled;
        }

        private static Order FindWorkingStopLossOrder(Account account, Instrument instrument, string signalTag = null)
        {
            Order fallback = null;
            string expectedName = !string.IsNullOrEmpty(signalTag) ? signalTag + "_SL" : null;
            lock (account.Orders)
            {
                foreach (Order ord in account.Orders)
                {
                    if (ord != null &&
                        ord.Instrument == instrument &&
                        (ord.OrderType == OrderType.StopMarket || ord.OrderType == OrderType.StopLimit) &&
                        IsActiveWorkingOrder(ord.OrderState))
                    {
                        if (expectedName != null && string.Equals(ord.Name, expectedName, StringComparison.Ordinal))
                        {
                            return ord;
                        }
                        if (fallback == null)
                        {
                            fallback = ord;
                        }
                    }
                }
            }
            return fallback;
        }

        private static double FindWorkingStopLossPrice(Account account, Instrument instrument)
        {
            Order sl = FindWorkingStopLossOrder(account, instrument, null);
            return sl != null ? sl.StopPrice : 0;
        }

        private static double FindWorkingTakeProfitPrice(Account account, Instrument instrument)
        {
            lock (account.Orders)
            {
                foreach (Order ord in account.Orders)
                {
                    if (ord != null &&
                        ord.Instrument == instrument &&
                        ord.OrderType == OrderType.Limit &&
                        IsActiveWorkingOrder(ord.OrderState))
                    {
                        return ord.LimitPrice;
                    }
                }
            }
            return 0;
        }

        private static void CancelWorkingOrdersForInstrument(Account account, Instrument instrument)
        {
            List<Order> toCancel = new List<Order>();
            lock (account.Orders)
            {
                foreach (Order ord in account.Orders)
                {
                    if (ord != null &&
                        ord.Instrument == instrument &&
                        IsActiveWorkingOrder(ord.OrderState))
                    {
                        toCancel.Add(ord);
                    }
                }
            }
            if (toCancel.Count > 0)
            {
                account.Cancel(toCancel);
            }
        }

        private static bool IsClosingOrder(OrderAction action)
        {
            return action == OrderAction.Sell || action == OrderAction.BuyToCover;
        }

        private void DetachAccountHandlers()
        {
            if (boundAccount != null)
            {
                boundAccount.ExecutionUpdate -= OnAccountExecutionUpdate;
                boundAccount.OrderUpdate -= OnAccountOrderUpdate;
                boundAccount.PositionUpdate -= OnAccountPositionUpdate;
                boundAccount = null;
                boundAccountName = string.Empty;
            }
        }

        private void DisposeSubscriptions()
        {
            lock (stateLock)
            {
                foreach (KeyValuePair<string, BarsRequest> kvp in activeBarsRequests)
                {
                    try { kvp.Value.Dispose(); } catch (Exception) { }
                }
                activeBarsRequests.Clear();
                subscribedInstruments.Clear();
            }
        }

        private void CloseActiveClient()
        {
            Interlocked.Increment(ref activeSessionGen);
            lock (writerLock)
            {
                try { if (activeWriter != null) activeWriter.Dispose(); } catch (Exception) { }
                try { if (activeClient != null) activeClient.Close(); } catch (Exception) { }
                activeWriter = null;
                activeClient = null;
            }
        }

        private void SendResponse(string requestId, bool ok, object data, string error)
        {
            SendResponseForSession(Interlocked.Read(ref currentCommandSessionGen), requestId, ok, data, error);
        }

        private void SendResponseForSession(long sessionGen, string requestId, bool ok, object data, string error)
        {
            if (sessionGen != Interlocked.Read(ref activeSessionGen))
            {
                return;
            }
            Dictionary<string, object> env = new Dictionary<string, object>
            {
                { "kind", "response" },
                { "schema_version", SchemaVersion },
                { "request_id", requestId ?? string.Empty },
                { "ok", ok },
                { "data", data },
                { "error", error }
            };
            WriteFrame(env);
        }

        private void SendEvent(Dictionary<string, object> ev)
        {
            Dictionary<string, object> env = new Dictionary<string, object>
            {
                { "kind", "event" },
                { "schema_version", SchemaVersion },
                { "event", ev }
            };
            WriteFrame(env);
        }

        private void WriteFrame(Dictionary<string, object> obj)
        {
            string line = MiniJson.Serialize(obj);
            if (Encoding.UTF8.GetByteCount(line) > MaxFrameBytes)
            {
                Print("ProtoGenNt8Bridge dropped oversized outbound frame");
                return;
            }
            lock (writerLock)
            {
                if (activeWriter == null)
                {
                    return;
                }
                try
                {
                    activeWriter.WriteLine(line);
                }
                catch (Exception)
                {
                    // Connection dropped; AcceptLoop will clean up.
                }
            }
        }

        private static string FormatUtc(DateTime utc)
        {
            return utc.ToUniversalTime().ToString("yyyy-MM-dd'T'HH:mm:ss'Z'", CultureInfo.InvariantCulture);
        }

        private static string FormatMoney(double value)
        {
            return value.ToString("0.00", CultureInfo.InvariantCulture);
        }

        private static string FormatDecimal(double value)
        {
            return value.ToString("0.########", CultureInfo.InvariantCulture);
        }

        private static string GetString(Dictionary<string, object> obj, string key, string fallback)
        {
            object val;
            if (obj != null && obj.TryGetValue(key, out val) && val != null)
            {
                return Convert.ToString(val, CultureInfo.InvariantCulture);
            }
            return fallback;
        }

        private static bool GetBool(Dictionary<string, object> obj, string key, bool fallback)
        {
            object val;
            if (obj != null && obj.TryGetValue(key, out val) && val != null)
            {
                if (val is bool) return (bool)val;
                bool parsed;
                if (bool.TryParse(Convert.ToString(val, CultureInfo.InvariantCulture), out parsed)) return parsed;
            }
            return fallback;
        }

        private static int GetInt(Dictionary<string, object> obj, string key, int fallback)
        {
            object val;
            if (obj != null && obj.TryGetValue(key, out val) && val != null)
            {
                int parsed;
                if (int.TryParse(Convert.ToString(val, CultureInfo.InvariantCulture), NumberStyles.Integer, CultureInfo.InvariantCulture, out parsed))
                {
                    return parsed;
                }
            }
            return fallback;
        }

        private static double GetDouble(Dictionary<string, object> obj, string key, double fallback)
        {
            object val;
            if (obj != null && obj.TryGetValue(key, out val) && val != null)
            {
                double parsed;
                if (double.TryParse(Convert.ToString(val, CultureInfo.InvariantCulture), NumberStyles.Float, CultureInfo.InvariantCulture, out parsed))
                {
                    return parsed;
                }
            }
            return fallback;
        }

        private static Dictionary<string, object> GetObject(Dictionary<string, object> obj, string key)
        {
            object val;
            if (obj != null && obj.TryGetValue(key, out val))
            {
                return val as Dictionary<string, object>;
            }
            return null;
        }

        // =====================================================================
        // Minimal self-contained JSON codec (zero external DLL dependencies)
        // =====================================================================
        private static class MiniJson
        {
            public static Dictionary<string, object> ParseObject(string json)
            {
                Parser p = new Parser(json);
                object val = p.ParseValue();
                Dictionary<string, object> dict = val as Dictionary<string, object>;
                if (dict == null)
                {
                    throw new FormatException("expected top-level JSON object");
                }
                return dict;
            }

            public static string Serialize(object obj)
            {
                StringBuilder sb = new StringBuilder();
                WriteValue(sb, obj);
                return sb.ToString();
            }

            private static void WriteValue(StringBuilder sb, object val)
            {
                if (val == null)
                {
                    sb.Append("null");
                }
                else if (val is string)
                {
                    WriteString(sb, (string)val);
                }
                else if (val is bool)
                {
                    sb.Append((bool)val ? "true" : "false");
                }
                else if (val is int || val is long || val is uint || val is ulong)
                {
                    sb.Append(Convert.ToString(val, CultureInfo.InvariantCulture));
                }
                else if (val is double)
                {
                    double dv = (double)val;
                    sb.Append(double.IsNaN(dv) || double.IsInfinity(dv) ? "null" : dv.ToString(CultureInfo.InvariantCulture));
                }
                else if (val is float)
                {
                    float fv = (float)val;
                    sb.Append(float.IsNaN(fv) || float.IsInfinity(fv) ? "null" : fv.ToString(CultureInfo.InvariantCulture));
                }
                else if (val is decimal)
                {
                    sb.Append(Convert.ToString(val, CultureInfo.InvariantCulture));
                }
                else if (val is IDictionary<string, object>)
                {
                    IDictionary<string, object> dict = (IDictionary<string, object>)val;
                    sb.Append('{');
                    bool first = true;
                    foreach (KeyValuePair<string, object> kvp in dict)
                    {
                        if (!first) sb.Append(',');
                        first = false;
                        WriteString(sb, kvp.Key);
                        sb.Append(':');
                        WriteValue(sb, kvp.Value);
                    }
                    sb.Append('}');
                }
                else if (val is IList<object>)
                {
                    IList<object> list = (IList<object>)val;
                    sb.Append('[');
                    for (int i = 0; i < list.Count; i++)
                    {
                        if (i > 0) sb.Append(',');
                        WriteValue(sb, list[i]);
                    }
                    sb.Append(']');
                }
                else
                {
                    WriteString(sb, Convert.ToString(val, CultureInfo.InvariantCulture));
                }
            }

            private static void WriteString(StringBuilder sb, string s)
            {
                sb.Append('"');
                for (int i = 0; i < s.Length; i++)
                {
                    char c = s[i];
                    switch (c)
                    {
                        case '"': sb.Append("\\\""); break;
                        case '\\': sb.Append("\\\\"); break;
                        case '\b': sb.Append("\\b"); break;
                        case '\f': sb.Append("\\f"); break;
                        case '\n': sb.Append("\\n"); break;
                        case '\r': sb.Append("\\r"); break;
                        case '\t': sb.Append("\\t"); break;
                        default:
                            if (c < ' ')
                            {
                                sb.Append("\\u");
                                sb.Append(((int)c).ToString("x4", CultureInfo.InvariantCulture));
                            }
                            else
                            {
                                sb.Append(c);
                            }
                            break;
                    }
                }
                sb.Append('"');
            }

            private sealed class Parser
            {
                private const int MaxDepth = 16;
                private readonly string src;
                private int pos;
                private int depth;

                public Parser(string json)
                {
                    src = json ?? string.Empty;
                    pos = 0;
                    depth = 0;
                }

                public object ParseValue()
                {
                    SkipWs();
                    if (pos >= src.Length) throw new FormatException("unexpected end of JSON");
                    char c = src[pos];
                    if (c == '{') return ParseObject();
                    if (c == '[') return ParseArray();
                    if (c == '"') return ParseString();
                    if (c == 't') return ParseLiteral("true", true);
                    if (c == 'f') return ParseLiteral("false", false);
                    if (c == 'n') return ParseLiteral("null", null);
                    if (c == '-' || (c >= '0' && c <= '9')) return ParseNumber();
                    throw new FormatException("unexpected character in JSON: " + c);
                }

                private Dictionary<string, object> ParseObject()
                {
                    if (++depth > MaxDepth) throw new FormatException("JSON nesting depth exceeded maximum");
                    Dictionary<string, object> dict = new Dictionary<string, object>(StringComparer.Ordinal);
                    pos++; // '{'
                    SkipWs();
                    if (pos < src.Length && src[pos] == '}') { pos++; depth--; return dict; }
                    while (pos < src.Length)
                    {
                        SkipWs();
                        string key = ParseString();
                        SkipWs();
                        if (pos >= src.Length || src[pos] != ':') throw new FormatException("expected ':'");
                        pos++;
                        dict[key] = ParseValue();
                        SkipWs();
                        if (pos >= src.Length) throw new FormatException("unterminated object");
                        if (src[pos] == '}') { pos++; depth--; return dict; }
                        if (src[pos] != ',') throw new FormatException("expected ',' or '}'");
                        pos++;
                    }
                    throw new FormatException("unterminated object");
                }

                private List<object> ParseArray()
                {
                    if (++depth > MaxDepth) throw new FormatException("JSON nesting depth exceeded maximum");
                    List<object> list = new List<object>();
                    pos++; // '['
                    SkipWs();
                    if (pos < src.Length && src[pos] == ']') { pos++; depth--; return list; }
                    while (pos < src.Length)
                    {
                        list.Add(ParseValue());
                        SkipWs();
                        if (pos >= src.Length) throw new FormatException("unterminated array");
                        if (src[pos] == ']') { pos++; depth--; return list; }
                        if (src[pos] != ',') throw new FormatException("expected ',' or ']'");
                        pos++;
                    }
                    throw new FormatException("unterminated array");
                }

                private string ParseString()
                {
                    if (pos >= src.Length || src[pos] != '"') throw new FormatException("expected '\"'");
                    pos++;
                    StringBuilder sb = new StringBuilder();
                    while (pos < src.Length)
                    {
                        char c = src[pos++];
                        if (c == '"') return sb.ToString();
                        if (c == '\\')
                        {
                            if (pos >= src.Length) throw new FormatException("unterminated escape");
                            char esc = src[pos++];
                            switch (esc)
                            {
                                case '"': sb.Append('"'); break;
                                case '\\': sb.Append('\\'); break;
                                case '/': sb.Append('/'); break;
                                case 'b': sb.Append('\b'); break;
                                case 'f': sb.Append('\f'); break;
                                case 'n': sb.Append('\n'); break;
                                case 'r': sb.Append('\r'); break;
                                case 't': sb.Append('\t'); break;
                                case 'u':
                                    if (pos + 4 > src.Length) throw new FormatException("bad unicode escape");
                                    string hex = src.Substring(pos, 4);
                                    pos += 4;
                                    sb.Append((char)Convert.ToInt32(hex, 16));
                                    break;
                                default:
                                    throw new FormatException("invalid escape: \\" + esc);
                            }
                        }
                        else
                        {
                            sb.Append(c);
                        }
                    }
                    throw new FormatException("unterminated string");
                }

                private object ParseLiteral(string literal, object value)
                {
                    if (pos + literal.Length > src.Length || string.CompareOrdinal(src, pos, literal, 0, literal.Length) != 0)
                    {
                        throw new FormatException("invalid literal, expected " + literal);
                    }
                    pos += literal.Length;
                    return value;
                }

                private string ParseNumber()
                {
                    int start = pos;
                    if (src[pos] == '-') pos++;
                    while (pos < src.Length && src[pos] >= '0' && src[pos] <= '9') pos++;
                    if (pos < src.Length && src[pos] == '.')
                    {
                        pos++;
                        while (pos < src.Length && src[pos] >= '0' && src[pos] <= '9') pos++;
                    }
                    if (pos < src.Length && (src[pos] == 'e' || src[pos] == 'E'))
                    {
                        pos++;
                        if (pos < src.Length && (src[pos] == '+' || src[pos] == '-')) pos++;
                        while (pos < src.Length && src[pos] >= '0' && src[pos] <= '9') pos++;
                    }
                    return src.Substring(start, pos - start);
                }

                private void SkipWs()
                {
                    while (pos < src.Length && (src[pos] == ' ' || src[pos] == '\t' || src[pos] == '\r' || src[pos] == '\n'))
                    {
                        pos++;
                    }
                }
            }
        }
    }
}
