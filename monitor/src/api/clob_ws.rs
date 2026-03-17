use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async, tungstenite::Message};

const WS_URL: &str = "wss://ws-subscriptions-clob.polymarket.com/ws/market";
const PING_INTERVAL_SECS: u64 = 50;

// ── Inbound event types ───────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum WsEvent {
    Connected,
    BestBidAsk {
        asset_id: String,
        best_bid: f64,
        best_ask: f64,
        spread: f64,
    },
    LastTradePrice {
        asset_id: String,
        price: f64,
    },
    TickSizeChange {
        asset_id: String,
        new_tick_size: f64,
    },
    MarketResolved {
        condition_id: String,
        winning_asset_id: String,
        winning_outcome: String,
    },
    Book {
        asset_id: String,
        best_bid: f64,
        best_ask: f64,
    },
}

// ── Raw serde types ───────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct RawEvent {
    event_type: String,
    #[serde(default)]
    asset_id: String,
    #[serde(default)]
    market: String,
    // best_bid_ask
    #[serde(default)]
    best_bid: String,
    #[serde(default)]
    best_ask: String,
    #[serde(default)]
    spread: String,
    // price_change — nested array
    #[serde(default)]
    price_changes: Vec<PriceChange>,
    // last_trade_price
    #[serde(default)]
    price: String,
    // tick_size_change
    #[serde(default)]
    new_tick_size: String,
    // market_resolved
    #[serde(default)]
    winning_asset_id: String,
    #[serde(default)]
    winning_outcome: String,
    // book snapshot
    #[serde(default)]
    bids: Vec<Level>,
    #[serde(default)]
    asks: Vec<Level>,
}

#[derive(Deserialize)]
struct PriceChange {
    #[serde(default)]
    asset_id: String,
    #[serde(default)]
    best_bid: String,
    #[serde(default)]
    best_ask: String,
}

#[derive(Deserialize)]
struct Level {
    price: String,
    #[allow(dead_code)]
    size: String,
}

fn parse_f64(s: &str) -> f64 {
    s.parse().unwrap_or(0.0)
}

/// Round to 3 decimal places to avoid floating-point noise from DOWN token inversion.
fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn best_from_book(levels: &[Level], highest: bool) -> f64 {
    levels
        .iter()
        .map(|l| parse_f64(&l.price))
        .fold(
            if highest { f64::NEG_INFINITY } else { f64::INFINITY },
            |acc, p| if highest { acc.max(p) } else { acc.min(p) },
        )
}

// ── WebSocket task ────────────────────────────────────────────────────────────

pub async fn run(token_up: String, token_down: String, tx: mpsc::Sender<WsEvent>) -> Result<()> {
    loop {
        match connect_and_subscribe(&token_up, &token_down, &tx).await {
            Ok(_) => break,
            Err(e) => {
                eprintln!("[ws] error: {e}, reconnecting in 2s…");
                tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;
            }
        }
    }
    Ok(())
}

async fn connect_and_subscribe(
    token_up: &str,
    token_down: &str,
    tx: &mpsc::Sender<WsEvent>,
) -> Result<()> {
    let (ws_stream, _) = connect_async(WS_URL).await?;
    let (mut write, mut read) = ws_stream.split();

    let sub = serde_json::json!({
        "assets_ids": [token_up, token_down],
        "type": "market",
        "custom_feature_enabled": true
    });
    write.send(Message::Text(sub.to_string().into())).await?;
    let _ = tx.send(WsEvent::Connected).await;

    let mut ping_interval =
        tokio::time::interval(tokio::time::Duration::from_secs(PING_INTERVAL_SECS));
    ping_interval.tick().await;

    loop {
        tokio::select! {
            _ = ping_interval.tick() => {
                write.send(Message::Text("PING".into())).await?;
            }
            msg = read.next() => {
                match msg {
                    None => return Err(anyhow::anyhow!("ws stream closed")),
                    Some(Err(e)) => return Err(e.into()),
                    Some(Ok(Message::Text(text))) => {
                        if text == "PONG" { continue; }
                        for event in parse_message(&text, token_up, token_down) {
                            let _ = tx.send(event).await;
                        }
                    }
                    Some(Ok(Message::Ping(data))) => {
                        write.send(Message::Pong(data)).await?;
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Parse a WS message — may contain multiple events (array batches).
fn parse_message(text: &str, token_up: &str, token_down: &str) -> Vec<WsEvent> {
    if text.trim_start().starts_with('[') {
        let arr: Vec<serde_json::Value> = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(_) => return vec![],
        };
        arr.into_iter().filter_map(|v| parse_value(v, token_up, token_down)).collect()
    } else {
        match serde_json::from_str(text).ok().and_then(|v| parse_value(v, token_up, token_down)) {
            Some(ev) => vec![ev],
            None => vec![],
        }
    }
}

fn parse_value(v: serde_json::Value, token_up: &str, token_down: &str) -> Option<WsEvent> {
    let raw: RawEvent = serde_json::from_value(v).ok()?;
    match raw.event_type.as_str() {
        "best_bid_ask" => {
            let (best_bid, best_ask, spread) = if raw.asset_id == token_up {
                let b = round3(parse_f64(&raw.best_bid));
                let a = round3(parse_f64(&raw.best_ask));
                (b, a, round3((a - b).abs()))
            } else if raw.asset_id == token_down {
                let dn_bid = parse_f64(&raw.best_bid);
                let dn_ask = parse_f64(&raw.best_ask);
                if dn_bid == 0.0 && dn_ask == 0.0 { return None; }
                let b = round3(1.0 - dn_ask);
                let a = round3(1.0 - dn_bid);
                (b, a, round3((a - b).abs()))
            } else {
                return None;
            };
            Some(WsEvent::BestBidAsk { asset_id: raw.asset_id, best_bid, best_ask, spread })
        }
        // price_change: find UP entry first; if absent, derive from DOWN entry
        "price_change" => {
            let changes = &raw.price_changes;
            let (best_bid, best_ask) = if let Some(up) = changes.iter().find(|pc| pc.asset_id == token_up) {
                (round3(parse_f64(&up.best_bid)), round3(parse_f64(&up.best_ask)))
            } else if let Some(dn) = changes.iter().find(|pc| pc.asset_id == token_down) {
                let dn_bid = parse_f64(&dn.best_bid);
                let dn_ask = parse_f64(&dn.best_ask);
                if dn_bid == 0.0 && dn_ask == 0.0 { return None; }
                (round3(1.0 - dn_ask), round3(1.0 - dn_bid))
            } else {
                return None;
            };
            if best_bid == 0.0 && best_ask == 0.0 {
                return None;
            }
            let spread = (best_ask - best_bid).abs();
            Some(WsEvent::BestBidAsk {
                asset_id: raw.asset_id,
                best_bid,
                best_ask,
                spread,
            })
        }
        "last_trade_price" => Some(WsEvent::LastTradePrice {
            asset_id: raw.asset_id,
            price: parse_f64(&raw.price),
        }),
        "tick_size_change" => Some(WsEvent::TickSizeChange {
            asset_id: raw.asset_id,
            new_tick_size: parse_f64(&raw.new_tick_size),
        }),
        "market_resolved" => Some(WsEvent::MarketResolved {
            condition_id: raw.market,
            winning_asset_id: raw.winning_asset_id,
            winning_outcome: raw.winning_outcome,
        }),
        "book" => {
            let (best_bid, best_ask) = if raw.asset_id == token_up {
                let bid = best_from_book(&raw.bids, true);
                let ask = best_from_book(&raw.asks, false);
                (round3(if bid == f64::NEG_INFINITY { 0.0 } else { bid }),
                 round3(if ask == f64::INFINITY { 1.0 } else { ask }))
            } else if raw.asset_id == token_down {
                let dn_bid = best_from_book(&raw.bids, true);
                let dn_ask = best_from_book(&raw.asks, false);
                let dn_bid = if dn_bid == f64::NEG_INFINITY { 0.0 } else { dn_bid };
                let dn_ask = if dn_ask == f64::INFINITY { 1.0 } else { dn_ask };
                (round3(1.0 - dn_ask), round3(1.0 - dn_bid))
            } else {
                return None;
            };
            Some(WsEvent::Book { asset_id: raw.asset_id, best_bid, best_ask })
        }
        _ => None,
    }
}
