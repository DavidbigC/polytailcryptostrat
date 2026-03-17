use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use serde::Deserialize;

// Fetches active BTC 5m events via tag filter — fast (~5s vs 35s for full series)
const EVENTS_URL: &str =
    "https://gamma-api.polymarket.com/events?tag_slug=bitcoin&closed=false&active=true&limit=500&order=endDate&ascending=true";

#[derive(Debug, Clone)]
pub struct MarketInfo {
    pub event_id: String,
    pub condition_id: String,
    pub token_up: String,
    pub token_down: String,
    pub end_date: DateTime<Utc>,
    pub title: String,
}

// ── REST types ────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct Event {
    id: String,
    ticker: Option<String>,
    #[serde(rename = "endDate")]
    end_date: Option<String>,
    #[serde(rename = "enableOrderBook")]
    enable_order_book: Option<bool>,
    title: Option<String>,
    markets: Option<Vec<Market>>,
}

#[derive(Deserialize)]
struct Market {
    #[serde(rename = "conditionId")]
    condition_id: String,
    #[serde(rename = "clobTokenIds")]
    clob_token_ids: String,
}

// ── Public API ────────────────────────────────────────────────────────────────

/// Fetch raw resolution data. Returns (closed, outcomePrices_str, Option<outcome>).
/// outcome is Some("UP"/"DOWN") only when outcomePrices contains a definitive "1".
pub async fn fetch_resolution_raw(
    client: &reqwest::Client,
    condition_id: &str,
) -> Option<(bool, String, Option<String>)> {
    let url = format!(
        "https://gamma-api.polymarket.com/markets?condition_ids={}",
        condition_id
    );
    let markets: Vec<serde_json::Value> = client.get(&url).send().await.ok()?.json().await.ok()?;
    let m = markets.first()?;

    let closed = m.get("closed").and_then(|v| v.as_bool()).unwrap_or(false);
    let prices_raw = m.get("outcomePrices").and_then(|v| v.as_str()).unwrap_or("null").to_string();

    let outcome = serde_json::from_str::<Vec<String>>(&prices_raw).ok().and_then(|prices| {
        if prices.get(0).map(|p| p == "1").unwrap_or(false) {
            Some("UP".to_string())
        } else if prices.get(1).map(|p| p == "1").unwrap_or(false) {
            Some("DOWN".to_string())
        } else {
            None
        }
    });

    Some((closed, prices_raw, outcome))
}

/// Fetch the nearest active CLOB-enabled BTC 5-min market.
pub async fn fetch_nearest_market(client: &reqwest::Client) -> Result<MarketInfo> {
    let events: Vec<Event> = client
        .get(EVENTS_URL)
        .send()
        .await?
        .json()
        .await?;

    let now = Utc::now();

    // Filter to btc-updown-5m tickers with CLOB enabled, end_date in future
    let mut candidates: Vec<(DateTime<Utc>, Event)> = events
        .into_iter()
        .filter(|e| {
            e.enable_order_book.unwrap_or(false)
                && e.ticker
                    .as_deref()
                    .map(|t| t.starts_with("btc-updown-5m-"))
                    .unwrap_or(false)
        })
        .filter_map(|e| {
            let end = e.end_date.as_deref()?.parse::<DateTime<Utc>>().ok()?;
            if end > now { Some((end, e)) } else { None }
        })
        .collect();

    candidates.sort_by_key(|(end, _)| *end);

    let (end_date, event) = candidates
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("no active BTC 5m CLOB markets found"))?;

    // Markets are embedded in the event response — no extra fetch needed
    let market = event
        .markets
        .and_then(|mut ms| if ms.is_empty() { None } else { Some(ms.remove(0)) })
        .ok_or_else(|| anyhow!("event {} has no markets", event.id))?;

    let tokens: Vec<String> = serde_json::from_str(&market.clob_token_ids)?;
    if tokens.len() < 2 {
        return Err(anyhow!("expected 2 tokens, got {}", tokens.len()));
    }

    Ok(MarketInfo {
        event_id: event.id,
        condition_id: market.condition_id,
        token_up: tokens[0].clone(),
        token_down: tokens[1].clone(),
        end_date,
        title: event.title.unwrap_or_default(),
    })
}
