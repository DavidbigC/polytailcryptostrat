# Polymarket BTC 5-min Live Monitor — Plan

## Goal

A Rust terminal app that:
1. Finds the nearest active BTC 5-min market via REST
2. Subscribes to its live orderbook via WebSocket
3. Displays a live TUI with time remaining, best bid/ask, implied probability
4. Fires alerts when best_ask crosses 70/80/90% thresholds within the last 90s
5. Logs alert + final outcome for forward-testing

---

## Architecture

```
main.rs
├── api/
│   ├── gamma.rs       — REST: fetch active BTC markets, endDate, token IDs
│   └── clob_ws.rs     — WebSocket: subscribe & parse event stream
├── monitor.rs         — Core loop: time tracking, threshold detection, alert logic
├── tui.rs             — Terminal UI rendering (crossterm)
└── logger.rs          — CSV log of alerts + outcomes
```

---

## Key Data Sources

### REST (startup + market rotation)
- **Endpoint:** `https://gamma-api.polymarket.com/series?slug=btc-up-or-down-5m`
- **Purpose:** Get list of active CLOB-enabled events sorted by endDate
- **Pick:** Nearest market with `enableOrderBook=true`, `closed=false`, and `endDate > now`
- **From market detail:** extract `clobTokenIds[0]` (UP token) and `endDate`

### WebSocket (live data)
- **Endpoint:** `wss://ws-subscriptions-clob.polymarket.com/ws/market`
- **Subscribe message:**
  ```json
  {
    "assets_ids": ["<UP_token_id>"],
    "type": "market",
    "custom_feature_enabled": true
  }
  ```
- **Events we care about:**
  - `best_bid_ask` — real-time best bid/ask (primary signal)
  - `last_trade_price` — confirm activity
  - `market_resolved` — get outcome, log result
- **Keepalive:** send `"PING"` every 50s

---

## Implied Probability

```
implied_prob_up   = best_ask_UP   (cost to bet UP as taker)
implied_prob_down = 1 - best_bid_UP  (= best_ask_DOWN)
```

We watch `best_ask_UP`. When it's 0.92, the market says 92% chance BTC closes UP.

---

## Alert Logic

- Only fire alerts when `seconds_remaining <= 90`
- Alert thresholds: **70%, 80%, 90%**
- Fire once per threshold crossing per market (don't spam)
- Track which thresholds have already fired for current market

```
Alert conditions:
  best_ask_UP  > 0.70/0.80/0.90  → "UP  >70/80/90% with Xs remaining"
  best_bid_UP  < 0.30/0.20/0.10  → "DOWN >70/80/90% with Xs remaining"
  (equivalent: 1 - best_ask_DOWN > threshold)
```

---

## Market Rotation

- When `market_resolved` event arrives OR `seconds_remaining <= 0`:
  - Record outcome in log
  - Fetch next nearest BTC 5-min market via REST
  - Unsubscribe old token, subscribe new token
  - Reset alert state

---

## TUI Layout (crossterm)

```
╔══════════════════════════════════════════════╗
║  BTC 5m  │  09:35:00 UTC  │  ⏱ 3m 42s left  ║
╠══════════════════════════════════════════════╣
║  UP   best_ask: 0.512   best_bid: 0.500      ║
║  DOWN best_ask: 0.500   best_bid: 0.488      ║
║  Implied UP prob:  51.2%   Spread: 0.012     ║
║  Last trade: 0.505 (UP)                      ║
╠══════════════════════════════════════════════╣
║  ALERTS (this market)                        ║
║  [09:34:21] ⚡ UP >70% with 39s remaining    ║
╠══════════════════════════════════════════════╣
║  LOG (last 5 markets)                        ║
║  09:30 UP 94% @22s → WON  ✓                 ║
║  09:25 DOWN 81% @45s → WON  ✓               ║
║  09:20 UP 76% @88s → LOST ✗                 ║
╚══════════════════════════════════════════════╝
```

---

## CSV Log Format

```csv
timestamp,market_end,direction,threshold,seconds_remaining,prob_at_alert,outcome,won
2026-03-16T09:34:21Z,2026-03-16T09:35:00Z,UP,0.70,39,0.724,UP,true
```

---

## Rust Crates

| Crate | Purpose |
|---|---|
| `tokio` | Async runtime |
| `tokio-tungstenite` | WebSocket client |
| `reqwest` | REST API calls |
| `serde / serde_json` | JSON de/serialization |
| `chrono` | Time parsing and countdown |
| `crossterm` | Terminal UI |
| `sqlx` | Async SQLite |
| `anyhow` | Error handling |

---

## File Structure

```
polymarket/
├── plan.md
├── research.md
└── monitor/
    ├── Cargo.toml
    └── src/
        ├── main.rs
        ├── api/
        │   ├── mod.rs
        │   ├── gamma.rs
        │   └── clob_ws.rs
        ├── monitor.rs
        ├── tui.rs
        └── db.rs
```

---

## Implementation Phases

- [x] Phase 1 — Scaffold: `cargo new monitor`, add dependencies to Cargo.toml
- [x] Phase 2 — `gamma.rs`: fetch series, find nearest active CLOB market, return token ID + endDate
- [x] Phase 3 — `clob_ws.rs`: connect WS, send subscribe, parse `best_bid_ask` / `market_resolved` events
- [x] Phase 4 — `monitor.rs`: state machine (active market, countdown, threshold tracking, alert firing)
- [x] Phase 5 — `tui.rs`: crossterm render loop (refresh every WS event or every 1s for countdown)
- [x] Phase 6 — `db.rs`: SQLite setup via sqlx, `insert_alert`, `update_outcome`, `insert_market`
- [x] Phase 7 — `main.rs`: wire everything together, handle market rotation

---

## Decisions

1. **Market scope:** Monitor only the single nearest market. After it resolves, immediately fetch and subscribe to the next nearest.
2. **tick_size_change:** Handle it — update stored tick size and reflect in TUI display.
3. **Storage:** SQLite via `sqlx` (async). Two tables below.

---

## Database Schema (SQLite via sqlx)

```sql
-- One row per alert fired
CREATE TABLE alerts (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    fired_at      TEXT NOT NULL,         -- ISO8601 UTC
    market_end    TEXT NOT NULL,         -- ISO8601 UTC endDate of the market
    condition_id  TEXT NOT NULL,         -- 0x... market condition id
    direction     TEXT NOT NULL,         -- 'UP' or 'DOWN'
    threshold     REAL NOT NULL,         -- 0.70 / 0.80 / 0.90
    seconds_left  REAL NOT NULL,         -- seconds remaining when alert fired
    prob          REAL NOT NULL,         -- best_ask at alert time
    best_bid      REAL NOT NULL,
    best_ask      REAL NOT NULL,
    spread        REAL NOT NULL,
    outcome       TEXT,                  -- 'UP' or 'DOWN', filled on resolution
    won           INTEGER               -- 1 = won, 0 = lost, NULL = pending
);

-- One row per resolved market (for win rate tracking)
CREATE TABLE markets (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    condition_id  TEXT NOT NULL UNIQUE,
    market_end    TEXT NOT NULL,
    outcome       TEXT NOT NULL,         -- 'UP' or 'DOWN'
    resolved_at   TEXT NOT NULL
);
```
