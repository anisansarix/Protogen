//+------------------------------------------------------------------+
//|                                               ProtoGenBridge.mq5 |
//|                    ProtoGen Local Loopback TCP/JSON Bridge (v1)  |
//|  Draft for MetaEditor64 compile & MT5 Demo verification.         |
//|  Native MQL5 sockets only (zero DLLs). Loopback 127.0.0.1 only.  |
//+------------------------------------------------------------------+
#property copyright "ProtoGen"
#property version   "1.00"
#property strict

#define PG_SCHEMA_VERSION   1
#define PG_MAX_FRAME_BYTES  1048576
#define PG_IDEM_RING_SIZE   64

//--- Operator Inputs
input string InpHost             = "127.0.0.1";   // Loopback host ONLY (127.0.0.1 enforced)
input int    InpPort             = 19090;         // Local pg-mt5-bridge TCP port
input long   InpExpectedLogin    = 0;             // Expected MT5 account login (0 = reject handshake)
input string InpExpectedServer   = "";            // Expected MT5 broker server name
input string InpAuthToken        = "";            // Required per-install bridge secret (.protogen_bridge_token)
input bool   InpRequireDemo      = true;          // HARD interlock: require ACCOUNT_TRADE_MODE_DEMO
input int    InpTimerMs          = 50;            // Non-blocking poll timer (ms)
input int    InpHeartbeatMs      = 1000;          // Heartbeat interval (ms)
input int    InpMaxFramesPerTick = 16;            // Max JSON frames drained per timer event
input int    InpMaxDeviationPts  = 20;            // Default max slippage deviation (points)
input string InpSymbolsCsv       = "EURUSD,GBPUSD,USDJPY,USDCAD,AUDUSD,USDCHF,EURGBP,EURJPY,GBPJPY,AUDNZD,XAUUSD";

//--- Global State
int      g_socket          = INVALID_HANDLE;
bool     g_handshake_ok    = false;
string   g_rx_buffer       = "";
ulong    g_last_heartbeat  = 0;
ulong    g_last_reconnect  = 0;
string   g_symbols[];
string   g_idem_keys[PG_IDEM_RING_SIZE];
int      g_idem_head       = 0;

//+------------------------------------------------------------------+
//| Expert initialization                                            |
//+------------------------------------------------------------------+
int OnInit()
{
   if(InpHost != "127.0.0.1")
   {
      Print("[ProtoGenBridge] REFUSED: InpHost must be 127.0.0.1, got ", InpHost);
      return(INIT_PARAMETERS_INCORRECT);
   }
   if(InpPort <= 0 || InpPort > 65535)
   {
      Print("[ProtoGenBridge] REFUSED: invalid port ", InpPort);
      return(INIT_PARAMETERS_INCORRECT);
   }
   if(InpRequireDemo && AccountInfoInteger(ACCOUNT_TRADE_MODE) != ACCOUNT_TRADE_MODE_DEMO)
   {
      Print("[ProtoGenBridge] REFUSED: InpRequireDemo=true but terminal is not a DEMO account");
      return(INIT_FAILED);
   }

   int count = StringSplit(InpSymbolsCsv, ',', g_symbols);
   for(int i = 0; i < count; i++)
   {
      StringTrimLeft(g_symbols[i]);
      StringTrimRight(g_symbols[i]);
      if(StringLen(g_symbols[i]) > 0)
         SymbolSelect(g_symbols[i], true);
   }

   EventSetMillisecondTimer(MathMax(20, InpTimerMs));
   TryConnect();
   Print("[ProtoGenBridge] Initialized (schema v", PG_SCHEMA_VERSION, ", symbols=", ArraySize(g_symbols), ")");
   return(INIT_SUCCEEDED);
}

//+------------------------------------------------------------------+
//| Expert deinitialization                                          |
//+------------------------------------------------------------------+
void OnDeinit(const int reason)
{
   EventKillTimer();
   CloseSocketSafe();
   Print("[ProtoGenBridge] Stopped (reason=", reason, ")");
}

//+------------------------------------------------------------------+
//| Non-blocking tick handler: emit lightweight live quote event     |
//+------------------------------------------------------------------+
void OnTick()
{
   if(g_socket == INVALID_HANDLE || !g_handshake_ok)
      return;
   EmitTickEvent(_Symbol);
}

//+------------------------------------------------------------------+
//| Non-blocking timer: reconnect, drain frames, emit heartbeat      |
//+------------------------------------------------------------------+
void OnTimer()
{
   ulong now_ms = GetTickCount64();
   if(g_socket == INVALID_HANDLE || !SocketIsConnected(g_socket))
   {
      g_handshake_ok = false;
      if(now_ms - g_last_reconnect >= 2000)
      {
         g_last_reconnect = now_ms;
         TryConnect();
      }
      return;
   }

   ReadAvailableFrames();

   if(now_ms - g_last_heartbeat >= (ulong)MathMax(250, InpHeartbeatMs))
   {
      g_last_heartbeat = now_ms;
      EmitHeartbeatEvent();
   }
}

//+------------------------------------------------------------------+
//| Socket lifecycle helpers                                         |
//+------------------------------------------------------------------+
void TryConnect()
{
   CloseSocketSafe();
   int sock = SocketCreate();
   if(sock == INVALID_HANDLE)
      return;
   if(!SocketConnect(sock, InpHost, InpPort, 150))
   {
      SocketClose(sock);
      return;
   }
   g_socket       = sock;
   g_rx_buffer    = "";
   g_handshake_ok = false;
   Print("[ProtoGenBridge] Connected to ", InpHost, ":", InpPort);
}

void CloseSocketSafe()
{
   if(g_socket != INVALID_HANDLE)
   {
      SocketClose(g_socket);
      g_socket = INVALID_HANDLE;
   }
   g_rx_buffer    = "";
   g_handshake_ok = false;
}

bool SendFrame(const string json_line)
{
   if(g_socket == INVALID_HANDLE)
      return(false);
   string payload = json_line + "\n";
   uchar bytes[];
   int len = StringToCharArray(payload, bytes, 0, WHOLE_ARRAY, CP_UTF8);
   if(len <= 1)
      return(false);
   len -= 1; // drop trailing NUL
   if(len > PG_MAX_FRAME_BYTES)
      return(false);
   int sent = SocketSend(g_socket, bytes, len);
   if(sent != len)
   {
      CloseSocketSafe();
      return(false);
   }
   return(true);
}

void ReadAvailableFrames()
{
   int drained = 0;
   while(g_socket != INVALID_HANDLE && drained < InpMaxFramesPerTick)
   {
      uint readable = SocketIsReadable(g_socket);
      if(readable > 0)
      {
         uint to_read = (readable > 65536) ? 65536 : readable;
         uchar buf[];
         int n = SocketRead(g_socket, buf, to_read, 5);
         if(n <= 0)
            break;
         g_rx_buffer += CharArrayToString(buf, 0, n, CP_UTF8);
         if(StringLen(g_rx_buffer) > PG_MAX_FRAME_BYTES * 2)
         {
            Print("[ProtoGenBridge] RX buffer overflow guard triggered; closing socket");
            CloseSocketSafe();
            return;
         }
      }

      int nl = StringFind(g_rx_buffer, "\n");
      if(nl < 0)
         break;

      string line = StringSubstr(g_rx_buffer, 0, nl);
      g_rx_buffer = StringSubstr(g_rx_buffer, nl + 1);
      StringTrimRight(line);
      if(StringLen(line) == 0)
         continue;
      if(StringLen(line) > PG_MAX_FRAME_BYTES)
      {
         SendError("", "frame exceeds PG_MAX_FRAME_BYTES");
         CloseSocketSafe();
         return;
      }

      HandleFrame(line);
      drained++;
   }
}

//+------------------------------------------------------------------+
//| Command router                                                   |
//+------------------------------------------------------------------+
void HandleFrame(const string json)
{
   string req_id   = JsonGetString(json, "request_id");
   long schema_ver = JsonGetLong(json, "schema_version");
   if(schema_ver != PG_SCHEMA_VERSION)
   {
      SendError(req_id, StringFormat("schema_version mismatch: expected %d got %I64d", PG_SCHEMA_VERSION, schema_ver));
      return;
   }
   string cmd_obj  = JsonGetObject(json, "cmd");
   string cmd_type = JsonGetString(cmd_obj, "type");

   if(cmd_type == "handshake")
      HandleHandshake(req_id, cmd_obj);
   else if(cmd_type == "ping")
      HandlePing(req_id);
   else if(!g_handshake_ok)
      SendError(req_id, "handshake required before issuing commands");
   else if(cmd_type == "get_symbol_spec")
      HandleGetSymbolSpec(req_id, cmd_obj);
   else if(cmd_type == "fetch_bars")
      HandleFetchBars(req_id, cmd_obj);
   else if(cmd_type == "reconcile_state")
      HandleReconcileState(req_id, cmd_obj);
   else if(cmd_type == "order_send")
      HandleOrderSend(req_id, cmd_obj);
   else if(cmd_type == "modify_sltp")
      HandleModifySltp(req_id, cmd_obj);
   else if(cmd_type == "close_position")
      HandleClosePosition(req_id, cmd_obj);
   else
      SendError(req_id, "unknown command type: " + cmd_type);
}

//+------------------------------------------------------------------+
//| Handlers                                                         |
//+------------------------------------------------------------------+
bool ConstantTimeEquals(const string a, const string b)
{
   int la = StringLen(a);
   int lb = StringLen(b);
   if(la != lb) return false;
   int diff = 0;
   for(int i = 0; i < la; i++)
      diff |= (StringGetCharacter(a, i) ^ StringGetCharacter(b, i));
   return (diff == 0);
}

void HandleHandshake(const string req_id, const string cmd)
{
   long login_in         = JsonGetLong(cmd, "expected_login");
   string server_in      = JsonGetString(cmd, "expected_server");
   string auth_in        = JsonGetString(cmd, "auth_token");
   bool require_demo_in  = JsonGetBool(cmd, "require_demo", true);

   if(StringLen(InpAuthToken) == 0 || !ConstantTimeEquals(InpAuthToken, auth_in))
   {
      SendError(req_id, "bridge authentication token missing or invalid");
      return;
   }

   long actual_login     = AccountInfoInteger(ACCOUNT_LOGIN);
   string actual_server  = AccountInfoString(ACCOUNT_SERVER);
   long trade_mode       = AccountInfoInteger(ACCOUNT_TRADE_MODE);
   bool is_demo          = (trade_mode == ACCOUNT_TRADE_MODE_DEMO);

   if((InpRequireDemo || require_demo_in) && !is_demo)
   {
      SendError(req_id, "demo interlock rejected non-DEMO account");
      return;
   }
   if(InpExpectedLogin > 0 && actual_login != InpExpectedLogin)
   {
      SendError(req_id, "login mismatch against EA InpExpectedLogin");
      return;
   }
   if(login_in > 0 && actual_login != login_in)
   {
      SendError(req_id, "login mismatch against handshake expected_login");
      return;
   }
   if(StringLen(InpExpectedServer) > 0 && actual_server != InpExpectedServer)
   {
      SendError(req_id, "server mismatch against EA InpExpectedServer");
      return;
   }
   if(StringLen(server_in) > 0 && actual_server != server_in)
   {
      SendError(req_id, "server mismatch against handshake expected_server");
      return;
   }

   g_handshake_ok = true;
   string data = StringFormat(
      "{\"account_login\":%I64d,\"account_server\":\"%s\",\"is_demo\":%s,\"currency\":\"%s\",\"balance\":\"%s\",\"equity\":\"%s\",\"server_time_raw\":\"%s\",\"auth_token\":\"%s\"}",
      actual_login,
      JsonEscape(actual_server),
      is_demo ? "true" : "false",
      JsonEscape(AccountInfoString(ACCOUNT_CURRENCY)),
      DoubleToString(AccountInfoDouble(ACCOUNT_BALANCE), 2),
      DoubleToString(AccountInfoDouble(ACCOUNT_EQUITY), 2),
      FormatBrokerTime(TimeTradeServer()),
      JsonEscape(InpAuthToken)
   );
   SendOk(req_id, data);
}

void HandlePing(const string req_id)
{
   string data = StringFormat(
      "{\"balance\":\"%s\",\"equity\":\"%s\",\"server_time_raw\":\"%s\"}",
      DoubleToString(AccountInfoDouble(ACCOUNT_BALANCE), 2),
      DoubleToString(AccountInfoDouble(ACCOUNT_EQUITY), 2),
      FormatBrokerTime(TimeTradeServer())
   );
   SendOk(req_id, data);
}

void HandleGetSymbolSpec(const string req_id, const string cmd)
{
   string sym = JsonGetString(cmd, "symbol");
   if(!SymbolSelect(sym, true))
   {
      SendError(req_id, "symbol unavailable: " + sym);
      return;
   }
   int digits = (int)SymbolInfoInteger(sym, SYMBOL_DIGITS);
   double tick_size     = SymbolInfoDouble(sym, SYMBOL_TRADE_TICK_SIZE);
   double tick_value    = SymbolInfoDouble(sym, SYMBOL_TRADE_TICK_VALUE);
   double contract_size = SymbolInfoDouble(sym, SYMBOL_TRADE_CONTRACT_SIZE);
   double vol_min       = SymbolInfoDouble(sym, SYMBOL_VOLUME_MIN);
   double vol_max       = SymbolInfoDouble(sym, SYMBOL_VOLUME_MAX);
   double vol_step      = SymbolInfoDouble(sym, SYMBOL_VOLUME_STEP);
   long stops_level     = SymbolInfoInteger(sym, SYMBOL_TRADE_STOPS_LEVEL);
   double bid           = SymbolInfoDouble(sym, SYMBOL_BID);
   double ask           = SymbolInfoDouble(sym, SYMBOL_ASK);
   double swap_long     = SymbolInfoDouble(sym, SYMBOL_SWAP_LONG);
   double swap_short    = SymbolInfoDouble(sym, SYMBOL_SWAP_SHORT);

   MqlTick last_tick;
   datetime quote_time = 0;
   if(SymbolInfoTick(sym, last_tick))
      quote_time = last_tick.time;
   if(quote_time <= 0)
      quote_time = (datetime)SymbolInfoInteger(sym, SYMBOL_TIME);
   string quote_time_str = (quote_time > 0) ? FormatBrokerTime(quote_time) : "";

   string data = StringFormat(
      "{\"symbol\":\"%s\",\"digits\":%d,\"tick_size\":\"%s\",\"tick_value\":\"%s\",\"contract_size\":\"%s\",\"volume_min\":\"%s\",\"volume_max\":\"%s\",\"volume_step\":\"%s\",\"stops_level_points\":%I64d,\"bid\":\"%s\",\"ask\":\"%s\",\"swap_long\":\"%s\",\"swap_short\":\"%s\",\"quote_time_raw\":\"%s\",\"server_time_raw\":\"%s\"}",
      JsonEscape(sym),
      digits,
      DoubleToString(tick_size, MathMax(digits, 5)),
      DoubleToString(tick_value, 6),
      DoubleToString(contract_size, 2),
      DoubleToString(vol_min, 2),
      DoubleToString(vol_max, 2),
      DoubleToString(vol_step, 2),
      stops_level,
      DoubleToString(bid, digits),
      DoubleToString(ask, digits),
      DoubleToString(swap_long, 4),
      DoubleToString(swap_short, 4),
      quote_time_str,
      quote_time_str
   );
   SendOk(req_id, data);
}

void HandleFetchBars(const string req_id, const string cmd)
{
   string sym = JsonGetString(cmd, "symbol");
   string tf_str = JsonGetString(cmd, "timeframe");
   int count = (int)JsonGetLong(cmd, "count");
   if(count <= 0 || count > 2000)
      count = 200;

   ENUM_TIMEFRAMES tf = ParseTimeframe(tf_str);
   if(tf == PERIOD_CURRENT)
   {
      SendError(req_id, "unsupported timeframe: " + tf_str);
      return;
   }
   if(!SymbolSelect(sym, true))
   {
      SendError(req_id, "symbol unavailable: " + sym);
      return;
   }

   MqlRates rates[];
   ArraySetAsSeries(rates, false); // oldest -> newest
   // Start at shift 1 to return CLOSED bars only (zero lookahead bias).
   int copied = CopyRates(sym, tf, 1, count, rates);
   if(copied < 0)
   {
      SendError(req_id, "CopyRates failed for " + sym);
      return;
   }

   int digits = (int)SymbolInfoInteger(sym, SYMBOL_DIGITS);
   string arr = "[";
   for(int i = 0; i < copied; i++)
   {
      if(i > 0) arr += ",";
      arr += StringFormat(
         "{\"broker_time_raw\":\"%s\",\"open\":\"%s\",\"high\":\"%s\",\"low\":\"%s\",\"close\":\"%s\",\"tick_volume\":%I64d,\"spread_points\":%d}",
         FormatBrokerTime(rates[i].time),
         DoubleToString(rates[i].open, digits),
         DoubleToString(rates[i].high, digits),
         DoubleToString(rates[i].low, digits),
         DoubleToString(rates[i].close, digits),
         rates[i].tick_volume,
         rates[i].spread
      );
   }
   arr += "]";
   string data = StringFormat("{\"symbol\":\"%s\",\"timeframe\":\"%s\",\"bars\":%s}", JsonEscape(sym), tf_str, arr);
   SendOk(req_id, data);
}

void HandleReconcileState(const string req_id, const string cmd)
{
   long lookback_days = JsonGetLong(cmd, "lookback_days");
   if(lookback_days <= 0) lookback_days = 7;

   string positions_json = "[";
   int p_total = PositionsTotal();
   int p_out = 0;
   for(int i = 0; i < p_total; i++)
   {
      ulong ticket = PositionGetTicket(i);
      if(ticket == 0) continue;
      string sym = PositionGetString(POSITION_SYMBOL);
      int digits = (int)SymbolInfoInteger(sym, SYMBOL_DIGITS);
      string dir = (PositionGetInteger(POSITION_TYPE) == POSITION_TYPE_BUY) ? "long" : "short";
      if(p_out > 0) positions_json += ",";
      positions_json += StringFormat(
         "{\"ticket\":%I64u,\"symbol\":\"%s\",\"direction\":\"%s\",\"magic_number\":%I64d,\"volume\":\"%s\",\"open_price\":\"%s\",\"stop_loss\":\"%s\",\"take_profit\":\"%s\",\"profit\":\"%s\",\"swap\":\"%s\"}",
         ticket,
         JsonEscape(sym),
         dir,
         PositionGetInteger(POSITION_MAGIC),
         DoubleToString(PositionGetDouble(POSITION_VOLUME), 2),
         DoubleToString(PositionGetDouble(POSITION_PRICE_OPEN), digits),
         DoubleToString(PositionGetDouble(POSITION_SL), digits),
         DoubleToString(PositionGetDouble(POSITION_TP), digits),
         DoubleToString(PositionGetDouble(POSITION_PROFIT), 2),
         DoubleToString(PositionGetDouble(POSITION_SWAP), 2)
      );
      p_out++;
   }
   positions_json += "]";

   string deals_json = "[";
   datetime from_dt = TimeTradeServer() - (datetime)(lookback_days * 86400);
   if(HistorySelect(from_dt, TimeTradeServer() + 3600))
   {
      int d_total = HistoryDealsTotal();
      int d_out = 0;
      for(int i = 0; i < d_total; i++)
      {
         ulong deal = HistoryDealGetTicket(i);
         if(deal == 0) continue;
         long entry = HistoryDealGetInteger(deal, DEAL_ENTRY);
         if(entry != DEAL_ENTRY_OUT && entry != DEAL_ENTRY_INOUT) continue;
         string sym = HistoryDealGetString(deal, DEAL_SYMBOL);
         int digits = (int)SymbolInfoInteger(sym, SYMBOL_DIGITS);
         if(d_out > 0) deals_json += ",";
         deals_json += StringFormat(
            "{\"deal_ticket\":%I64u,\"position_id\":%I64d,\"symbol\":\"%s\",\"magic_number\":%I64d,\"volume\":\"%s\",\"price\":\"%s\",\"profit\":\"%s\",\"commission\":\"%s\",\"swap\":\"%s\",\"broker_time_raw\":\"%s\"}",
            deal,
            HistoryDealGetInteger(deal, DEAL_POSITION_ID),
            JsonEscape(sym),
            HistoryDealGetInteger(deal, DEAL_MAGIC),
            DoubleToString(HistoryDealGetDouble(deal, DEAL_VOLUME), 2),
            DoubleToString(HistoryDealGetDouble(deal, DEAL_PRICE), digits),
            DoubleToString(HistoryDealGetDouble(deal, DEAL_PROFIT), 2),
            DoubleToString(HistoryDealGetDouble(deal, DEAL_COMMISSION), 2),
            DoubleToString(HistoryDealGetDouble(deal, DEAL_SWAP), 2),
            FormatBrokerTime((datetime)HistoryDealGetInteger(deal, DEAL_TIME))
         );
         d_out++;
      }
   }
   deals_json += "]";

   string data = StringFormat(
      "{\"balance\":\"%s\",\"equity\":\"%s\",\"positions\":%s,\"deals\":%s,\"server_time_raw\":\"%s\"}",
      DoubleToString(AccountInfoDouble(ACCOUNT_BALANCE), 2),
      DoubleToString(AccountInfoDouble(ACCOUNT_EQUITY), 2),
      positions_json,
      deals_json,
      FormatBrokerTime(TimeTradeServer())
   );
   SendOk(req_id, data);
}

ENUM_ORDER_TYPE_FILLING ResolveFillingMode(const string symbol)
{
   long flags = SymbolInfoInteger(symbol, SYMBOL_FILLING_MODE);
   if((flags & SYMBOL_FILLING_FOK) == SYMBOL_FILLING_FOK)
      return ORDER_FILLING_FOK;
   if((flags & SYMBOL_FILLING_IOC) == SYMBOL_FILLING_IOC)
      return ORDER_FILLING_IOC;
   return ORDER_FILLING_RETURN;
}

void HandleOrderSend(const string req_id, const string cmd)
{
   if(InpRequireDemo && AccountInfoInteger(ACCOUNT_TRADE_MODE) != ACCOUNT_TRADE_MODE_DEMO)
   {
      SendError(req_id, "order blocked: DEMO interlock active");
      return;
   }

   string idem_key = JsonGetString(cmd, "idempotency_key");
   if(StringLen(idem_key) == 0)
   {
      SendError(req_id, "order_send requires non-empty idempotency_key");
      return;
   }
   if(HasIdempotencyKey(idem_key))
   {
      SendError(req_id, "duplicate idempotency_key rejected: " + idem_key);
      return;
   }

   string sym      = JsonGetString(cmd, "symbol");
   string dir      = JsonGetString(cmd, "direction");
   double volume   = StringToDouble(JsonGetString(cmd, "volume"));
   double sl       = StringToDouble(JsonGetString(cmd, "stop_loss"));
   double tp       = StringToDouble(JsonGetString(cmd, "take_profit"));
   long magic      = JsonGetLong(cmd, "magic_number");
   long deviation  = JsonGetLong(cmd, "deviation_points");
   if(deviation <= 0) deviation = InpMaxDeviationPts;

   if(!TerminalInfoInteger(TERMINAL_TRADE_ALLOWED) || !MQLInfoInteger(MQL_TRADE_ALLOWED))
   {
      SendError(req_id, "trading is disabled in MT5 terminal or EA settings");
      return;
   }
   if(magic <= 0)
   {
      SendError(req_id, "order_send requires positive magic_number");
      return;
   }
   if(volume <= 0.0)
   {
      SendError(req_id, "order_send requires positive volume");
      return;
   }
   if(sl <= 0.0)
   {
      SendError(req_id, "order_send rejected: mandatory broker-side stop_loss missing");
      return;
   }
   if(!SymbolSelect(sym, true))
   {
      SendError(req_id, "symbol unavailable: " + sym);
      return;
   }

   double vol_min  = SymbolInfoDouble(sym, SYMBOL_VOLUME_MIN);
   double vol_max  = SymbolInfoDouble(sym, SYMBOL_VOLUME_MAX);
   double vol_step = SymbolInfoDouble(sym, SYMBOL_VOLUME_STEP);
   if(volume < vol_min - 1e-12 || volume > vol_max + 1e-12)
   {
      SendError(req_id, StringFormat("volume %.4f out of bounds [%.4f, %.4f]", volume, vol_min, vol_max));
      return;
   }
   if(vol_step > 0.0)
   {
      double steps = volume / vol_step;
      if(MathAbs(steps - MathRound(steps)) > 1e-6)
      {
         SendError(req_id, StringFormat("volume %.4f does not align to volume_step %.4f", volume, vol_step));
         return;
      }
   }

   int digits      = (int)SymbolInfoInteger(sym, SYMBOL_DIGITS);
   double point    = SymbolInfoDouble(sym, SYMBOL_POINT);
   double tick_sz  = SymbolInfoDouble(sym, SYMBOL_TRADE_TICK_SIZE);
   if(tick_sz <= 0.0) tick_sz = point;
   long stops_pts  = SymbolInfoInteger(sym, SYMBOL_TRADE_STOPS_LEVEL);
   double min_dist = stops_pts * point;
   double ask      = SymbolInfoDouble(sym, SYMBOL_ASK);
   double bid      = SymbolInfoDouble(sym, SYMBOL_BID);

   MqlTradeRequest req;
   MqlTradeResult  res;
   ZeroMemory(req);
   ZeroMemory(res);

   req.action    = TRADE_ACTION_DEAL;
   req.symbol    = sym;
   req.volume    = volume;
   req.magic     = (ulong)magic;
   req.deviation = (ulong)deviation;
   req.comment   = "PG:" + StringSubstr(idem_key, 0, 20);
   req.sl        = NormalizeDouble(MathRound(sl / tick_sz) * tick_sz, digits);
   req.tp        = (tp > 0.0) ? NormalizeDouble(MathRound(tp / tick_sz) * tick_sz, digits) : 0.0;
   req.type_filling = ResolveFillingMode(sym);

   if(dir == "long")
   {
      req.type  = ORDER_TYPE_BUY;
      req.price = ask;
      if(ask - req.sl < min_dist)
      {
         SendError(req_id, "SL violates broker stops_level for BUY");
         return;
      }
      if(req.tp > 0.0 && req.tp - ask < min_dist)
      {
         SendError(req_id, "TP violates broker stops_level for BUY");
         return;
      }
   }
   else if(dir == "short")
   {
      req.type  = ORDER_TYPE_SELL;
      req.price = bid;
      if(req.sl - bid < min_dist)
      {
         SendError(req_id, "SL violates broker stops_level for SELL");
         return;
      }
      if(req.tp > 0.0 && bid - req.tp < min_dist)
      {
         SendError(req_id, "TP violates broker stops_level for SELL");
         return;
      }
   }
   else
   {
      SendError(req_id, "invalid direction: " + dir);
      return;
   }

   bool ok = OrderSend(req, res);
   bool accepted = ok && (res.retcode == TRADE_RETCODE_DONE || res.retcode == TRADE_RETCODE_DONE_PARTIAL || res.retcode == TRADE_RETCODE_PLACED);
   if(!accepted)
   {
      SendError(req_id, StringFormat("OrderSend failed retcode=%u comment=%s", res.retcode, res.comment));
      return;
   }
   RecordIdempotencyKey(idem_key);

   string data = StringFormat(
      "{\"retcode\":%u,\"order\":%I64u,\"deal\":%I64u,\"filled_volume\":\"%s\",\"fill_price\":\"%s\",\"comment\":\"%s\"}",
      res.retcode,
      res.order,
      res.deal,
      DoubleToString(res.volume, 2),
      DoubleToString(res.price, digits),
      JsonEscape(res.comment)
   );
   SendOk(req_id, data);
}

void HandleModifySltp(const string req_id, const string cmd)
{
   ulong ticket = (ulong)JsonGetLong(cmd, "ticket");
   long magic   = JsonGetLong(cmd, "magic_number");
   double new_sl = StringToDouble(JsonGetString(cmd, "new_stop_loss"));
   double new_tp = StringToDouble(JsonGetString(cmd, "new_take_profit"));

   if(!PositionSelectByTicket(ticket))
   {
      SendError(req_id, "position ticket not found");
      return;
   }
   if(PositionGetInteger(POSITION_MAGIC) != magic)
   {
      SendError(req_id, "magic_number mismatch on modify_sltp");
      return;
   }

   string sym      = PositionGetString(POSITION_SYMBOL);
   int digits      = (int)SymbolInfoInteger(sym, SYMBOL_DIGITS);
   long pos_type   = PositionGetInteger(POSITION_TYPE);
   double cur_sl   = PositionGetDouble(POSITION_SL);
   double cur_tp   = PositionGetDouble(POSITION_TP);
   double norm_sl  = NormalizeDouble(new_sl, digits);
   double norm_tp  = (new_tp > 0.0) ? NormalizeDouble(new_tp, digits) : cur_tp;

   // HARD INVARIANT: favorable-only SL ratchet (never widen risk!)
   if(norm_sl <= 0.0)
   {
      SendError(req_id, "removing Stop-Loss is forbidden");
      return;
   }
   if(pos_type == POSITION_TYPE_BUY && cur_sl > 0.0 && norm_sl < cur_sl)
   {
      SendError(req_id, "refused SL widening on BUY position");
      return;
   }
   if(pos_type == POSITION_TYPE_SELL && cur_sl > 0.0 && norm_sl > cur_sl)
   {
      SendError(req_id, "refused SL widening on SELL position");
      return;
   }

   MqlTradeRequest req;
   MqlTradeResult  res;
   ZeroMemory(req);
   ZeroMemory(res);
   req.action   = TRADE_ACTION_SLTP;
   req.position = ticket;
   req.symbol   = sym;
   req.sl       = norm_sl;
   req.tp       = norm_tp;

   if(!OrderSend(req, res) || (res.retcode != TRADE_RETCODE_DONE && res.retcode != TRADE_RETCODE_NO_CHANGES))
   {
      SendError(req_id, StringFormat("modify SLTP failed retcode=%u comment=%s", res.retcode, res.comment));
      return;
   }
   SendOk(req_id, StringFormat("{\"retcode\":%u,\"ticket\":%I64u,\"stop_loss\":\"%s\",\"take_profit\":\"%s\"}",
      res.retcode, ticket, DoubleToString(norm_sl, digits), DoubleToString(norm_tp, digits)));
}

void HandleClosePosition(const string req_id, const string cmd)
{
   ulong ticket    = (ulong)JsonGetLong(cmd, "ticket");
   long magic      = JsonGetLong(cmd, "magic_number");
   bool emergency  = JsonGetBool(cmd, "emergency_flatten", false);

   if(!PositionSelectByTicket(ticket))
   {
      SendError(req_id, "position ticket not found");
      return;
   }
   if(!emergency && PositionGetInteger(POSITION_MAGIC) != magic)
   {
      SendError(req_id, "magic_number mismatch on close_position");
      return;
   }

   string sym    = PositionGetString(POSITION_SYMBOL);
   int digits    = (int)SymbolInfoInteger(sym, SYMBOL_DIGITS);
   long pos_type = PositionGetInteger(POSITION_TYPE);
   double vol    = PositionGetDouble(POSITION_VOLUME);

   MqlTradeRequest req;
   MqlTradeResult  res;
   ZeroMemory(req);
   ZeroMemory(res);
   req.action       = TRADE_ACTION_DEAL;
   req.position     = ticket;
   req.symbol       = sym;
   req.volume       = vol;
   req.magic        = (ulong)PositionGetInteger(POSITION_MAGIC);
   req.deviation    = emergency ? (ulong)MathMax(InpMaxDeviationPts * 10, 200) : (ulong)InpMaxDeviationPts;
   req.type_filling = ResolveFillingMode(sym);
   if(pos_type == POSITION_TYPE_BUY)
   {
      req.type  = ORDER_TYPE_SELL;
      req.price = SymbolInfoDouble(sym, SYMBOL_BID);
   }
   else
   {
      req.type  = ORDER_TYPE_BUY;
      req.price = SymbolInfoDouble(sym, SYMBOL_ASK);
   }

   if(!OrderSend(req, res) || (res.retcode != TRADE_RETCODE_DONE && res.retcode != TRADE_RETCODE_DONE_PARTIAL))
   {
      SendError(req_id, StringFormat("close failed retcode=%u comment=%s", res.retcode, res.comment));
      return;
   }
   SendOk(req_id, StringFormat("{\"retcode\":%u,\"ticket\":%I64u,\"fill_price\":\"%s\"}",
      res.retcode, ticket, DoubleToString(res.price, digits)));
}

//+------------------------------------------------------------------+
//| Event emitters                                                   |
//+------------------------------------------------------------------+
void EmitHeartbeatEvent()
{
   string msg = StringFormat(
      "{\"kind\":\"event\",\"schema_version\":%d,\"event\":{\"type\":\"heartbeat\",\"balance\":\"%s\",\"equity\":\"%s\",\"positions_count\":%d,\"server_time_raw\":\"%s\"}}",
      PG_SCHEMA_VERSION,
      DoubleToString(AccountInfoDouble(ACCOUNT_BALANCE), 2),
      DoubleToString(AccountInfoDouble(ACCOUNT_EQUITY), 2),
      PositionsTotal(),
      FormatBrokerTime(TimeTradeServer())
   );
   SendFrame(msg);
}

void EmitTickEvent(const string sym)
{
   MqlTick last_tick;
   datetime quote_time = 0;
   if(SymbolInfoTick(sym, last_tick))
      quote_time = last_tick.time;
   if(quote_time <= 0)
      quote_time = (datetime)SymbolInfoInteger(sym, SYMBOL_TIME);
   if(quote_time <= 0)
      return; // Never substitute request/server time for a missing quote timestamp.

   int digits    = (int)SymbolInfoInteger(sym, SYMBOL_DIGITS);
   long spread   = SymbolInfoInteger(sym, SYMBOL_SPREAD);
   double bid    = SymbolInfoDouble(sym, SYMBOL_BID);
   double ask    = SymbolInfoDouble(sym, SYMBOL_ASK);
   string msg = StringFormat(
      "{\"kind\":\"event\",\"schema_version\":%d,\"event\":{\"type\":\"tick\",\"symbol\":\"%s\",\"bid\":\"%s\",\"ask\":\"%s\",\"spread_points\":%I64d,\"server_time_raw\":\"%s\"}}",
      PG_SCHEMA_VERSION,
      JsonEscape(sym),
      DoubleToString(bid, digits),
      DoubleToString(ask, digits),
      spread,
      FormatBrokerTime(quote_time)
   );
   SendFrame(msg);
}

//+------------------------------------------------------------------+
//| Response builders & helpers                                      |
//+------------------------------------------------------------------+
void SendOk(const string req_id, const string data_json)
{
   string msg = StringFormat(
      "{\"kind\":\"response\",\"schema_version\":%d,\"request_id\":\"%s\",\"ok\":true,\"data\":%s,\"error\":null}",
      PG_SCHEMA_VERSION, JsonEscape(req_id), data_json
   );
   SendFrame(msg);
}

void SendError(const string req_id, const string err_text)
{
   string msg = StringFormat(
      "{\"kind\":\"response\",\"schema_version\":%d,\"request_id\":\"%s\",\"ok\":false,\"data\":null,\"error\":\"%s\"}",
      PG_SCHEMA_VERSION, JsonEscape(req_id), JsonEscape(err_text)
   );
   SendFrame(msg);
}

string FormatBrokerTime(const datetime dt)
{
   MqlDateTime s;
   TimeToStruct(dt, s);
   return StringFormat("%04d-%02d-%02dT%02d:%02d:%02d", s.year, s.mon, s.day, s.hour, s.min, s.sec);
}

ENUM_TIMEFRAMES ParseTimeframe(const string tf)
{
   if(tf == "M1")  return(PERIOD_M1);
   if(tf == "M5")  return(PERIOD_M5);
   if(tf == "M15") return(PERIOD_M15);
   if(tf == "M30") return(PERIOD_M30);
   if(tf == "H1")  return(PERIOD_H1);
   if(tf == "H4")  return(PERIOD_H4);
   if(tf == "D1")  return(PERIOD_D1);
   return(PERIOD_CURRENT);
}

bool HasIdempotencyKey(const string key)
{
   for(int i = 0; i < PG_IDEM_RING_SIZE; i++)
      if(g_idem_keys[i] == key) return(true);
   return(false);
}

void RecordIdempotencyKey(const string key)
{
   g_idem_keys[g_idem_head] = key;
   g_idem_head = (g_idem_head + 1) % PG_IDEM_RING_SIZE;
}

string JsonEscape(const string s)
{
   string out = s;
   StringReplace(out, "\\", "\\\\");
   StringReplace(out, "\"", "\\\"");
   StringReplace(out, "\r", " ");
   StringReplace(out, "\n", " ");
   return(out);
}

// Depth-aware top-level JSON field extractors handling null, nested keys, and escaped quotes/backslashes.
int JsonSkipWs(const string json, int pos)
{
   int n = StringLen(json);
   while(pos < n)
   {
      ushort ch = StringGetCharacter(json, pos);
      if(ch != ' ' && ch != '\t' && ch != '\r' && ch != '\n')
         break;
      pos++;
   }
   return(pos);
}

int JsonScanStringEnd(const string json, int q1)
{
   int n = StringLen(json);
   int i = q1 + 1;
   while(i < n)
   {
      ushort ch = StringGetCharacter(json, i);
      if(ch == '\\')
      {
         i += 2;
         continue;
      }
      if(ch == '"')
         return(i);
      i++;
   }
   return(-1);
}

int JsonSkipValue(const string json, int pos)
{
   int n = StringLen(json);
   pos = JsonSkipWs(json, pos);
   if(pos >= n) return(n);
   ushort ch = StringGetCharacter(json, pos);
   if(ch == '"')
   {
      int endq = JsonScanStringEnd(json, pos);
      return (endq < 0) ? n : endq + 1;
   }
   if(ch == '{' || ch == '[')
   {
      ushort open_c = ch;
      ushort close_c = (ch == '{') ? '}' : ']';
      int depth = 1;
      int i = pos + 1;
      while(i < n && depth > 0)
      {
         ushort c = StringGetCharacter(json, i);
         if(c == '"')
         {
            int eq = JsonScanStringEnd(json, i);
            if(eq < 0) return(n);
            i = eq + 1;
            continue;
         }
         if(c == open_c) depth++;
         else if(c == close_c) depth--;
         i++;
      }
      return(i);
   }
   int i = pos;
   while(i < n)
   {
      ushort c = StringGetCharacter(json, i);
      if(c == ',' || c == '}' || c == ']' || c == ' ' || c == '\t' || c == '\r' || c == '\n')
         break;
      i++;
   }
   return(i);
}

int JsonFindTopLevelValueStart(const string json, const string key)
{
   int n = StringLen(json);
   int pos = JsonSkipWs(json, 0);
   if(pos >= n || StringGetCharacter(json, pos) != '{') return(-1);
   pos++;
   while(pos < n)
   {
      pos = JsonSkipWs(json, pos);
      if(pos >= n || StringGetCharacter(json, pos) == '}') return(-1);
      if(StringGetCharacter(json, pos) != '"') return(-1);
      int key_end = JsonScanStringEnd(json, pos);
      if(key_end < 0) return(-1);
      string k = StringSubstr(json, pos + 1, key_end - pos - 1);
      pos = JsonSkipWs(json, key_end + 1);
      if(pos >= n || StringGetCharacter(json, pos) != ':') return(-1);
      int val_start = JsonSkipWs(json, pos + 1);
      if(k == key) return(val_start);
      pos = JsonSkipWs(json, JsonSkipValue(json, val_start));
      if(pos < n && StringGetCharacter(json, pos) == ',') pos++;
      else break;
   }
   return(-1);
}

string JsonUnescape(const string s)
{
   string out = "";
   int n = StringLen(s);
   for(int i = 0; i < n; i++)
   {
      ushort ch = StringGetCharacter(s, i);
      if(ch == '\\' && i + 1 < n)
      {
         ushort nxt = StringGetCharacter(s, i + 1);
         if(nxt == '"') { out += "\""; i++; continue; }
         if(nxt == '\\') { out += "\\"; i++; continue; }
         if(nxt == '/') { out += "/"; i++; continue; }
         if(nxt == 'n') { out += "\n"; i++; continue; }
         if(nxt == 'r') { out += "\r"; i++; continue; }
         if(nxt == 't') { out += "\t"; i++; continue; }
      }
      out += ShortToString(ch);
   }
   return(out);
}

string JsonGetObject(const string json, const string key)
{
   int val_start = JsonFindTopLevelValueStart(json, key);
   if(val_start < 0 || StringGetCharacter(json, val_start) != '{') return("");
   int val_end = JsonSkipValue(json, val_start);
   return StringSubstr(json, val_start, val_end - val_start);
}

string JsonGetString(const string json, const string key)
{
   int val_start = JsonFindTopLevelValueStart(json, key);
   if(val_start < 0 || StringGetCharacter(json, val_start) != '"') return("");
   int q2 = JsonScanStringEnd(json, val_start);
   if(q2 < 0) return("");
   return JsonUnescape(StringSubstr(json, val_start + 1, q2 - val_start - 1));
}

long JsonGetLong(const string json, const string key)
{
   int val_start = JsonFindTopLevelValueStart(json, key);
   if(val_start < 0) return(0);
   ushort ch = StringGetCharacter(json, val_start);
   if(ch == 'n' || ch == '"') return(0);
   int val_end = JsonSkipValue(json, val_start);
   string tok = StringSubstr(json, val_start, val_end - val_start);
   return StringToInteger(tok);
}

bool JsonGetBool(const string json, const string key, const bool default_val)
{
   int val_start = JsonFindTopLevelValueStart(json, key);
   if(val_start < 0) return(default_val);
   int val_end = JsonSkipValue(json, val_start);
   string tok = StringSubstr(json, val_start, val_end - val_start);
   if(tok == "true") return(true);
   if(tok == "false") return(false);
   return(default_val);
}
//+------------------------------------------------------------------+
