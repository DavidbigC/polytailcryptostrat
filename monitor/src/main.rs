mod api;
mod db;
mod monitor;
mod telegram;
mod tui;

use anyhow::Result;
use tokio::sync::mpsc;

use api::{clob_ws, gamma};
use monitor::{persist_alerts, MarketState};
use telegram::TelegramConfig;

const DB_PATH: &str = "polymarket.db";

#[tokio::main]
async fn main() -> Result<()> {
    let _ = dotenvy::dotenv(); // load .env if present, ignore if missing
    let pool = db::init(DB_PATH).await?;
    let http = reqwest::Client::new();

    let tg = TelegramConfig::from_env();
    if let Some(ref tg) = tg {
        println!("Telegram: enabled");
        tg.send(&http, "Polymarket monitor started").await;
    } else {
        println!("Telegram: disabled (set TGAPI + TELEGRAM_CHAT_ID to enable)");
    }

    println!("Fetching nearest BTC 5m market...");
    let info = gamma::fetch_nearest_market(&http).await?;
    println!("DB: {DB_PATH}");

    // Print lifetime P&L on startup so you see your running total
    if let Ok(summary) = db::pnl_summary(&pool).await {
        tui::print_pnl_summary(&summary);
    }

    run_loop(info, &http, &pool, tg.as_ref()).await
}

async fn run_loop(
    initial_info: gamma::MarketInfo,
    http: &reqwest::Client,
    pool: &sqlx::SqlitePool,
    tg: Option<&TelegramConfig>,
) -> Result<()> {
    let mut state = MarketState::new(initial_info);

    loop {
        tui::print_market_header(&state.info);

        let (ws_tx, mut ws_rx) = mpsc::channel::<clob_ws::WsEvent>(256);
        let token_up = state.info.token_up.clone();
        let token_down = state.info.token_down.clone();
        tokio::spawn(async move {
            let _ = clob_ws::run(token_up, token_down, ws_tx).await;
        });

        let mut resolved = false;

        // Fixed absolute deadline — computed once so it fires even if WS goes
        // completely silent or keeps streaming after market expiry.
        // Break WS loop 10s after market end, then REST-poll for resolution.
        let timeout_at = tokio::time::Instant::now()
            + tokio::time::Duration::from_millis(
                ((state.info.end_date - chrono::Utc::now()).num_milliseconds() + 10_000).max(0) as u64,
            );

        while !resolved {
            tokio::select! {
                _ = tokio::time::sleep_until(timeout_at) => {
                    // If the orderbook at expiry is clear (ask < 0.20 or > 0.80),
                    // skip REST polling — the gamma oracle takes too long and we already know.
                    let last_ask = state.book.best_ask;
                    let winning_outcome = if last_ask < 0.20 {
                        eprintln!("[monitor] clear orderbook (ask={last_ask:.3}) — resolving DOWN immediately");
                        "DOWN".to_string()
                    } else if last_ask > 0.80 {
                        eprintln!("[monitor] clear orderbook (ask={last_ask:.3}) — resolving UP immediately");
                        "UP".to_string()
                    } else {
                        // Genuinely ambiguous at expiry — poll REST until oracle resolves
                        eprintln!("[monitor] WS timeout — polling REST for resolution (ask={last_ask:.3})...");
                        poll_resolution(http, &state.info.condition_id).await
                    };
                    handle_ws_event(
                        clob_ws::WsEvent::MarketResolved {
                            condition_id: state.info.condition_id.clone(),
                            winning_asset_id: String::new(),
                            winning_outcome,
                        },
                        &mut state, pool, &mut resolved, tg, http,
                    ).await;
                    break;
                }
                msg = ws_rx.recv() => {
                    match msg {
                        None => break,
                        Some(ev) => handle_ws_event(ev, &mut state, pool, &mut resolved, tg, http).await,
                    }
                }
            }
        }

        // Rotate to next market
        println!("Waiting for next market...");
        loop {
            tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;
            match gamma::fetch_nearest_market(http).await {
                Ok(info) if info.condition_id != state.info.condition_id => {
                    state = MarketState::new(info);
                    break;
                }
                Ok(_) => continue,
                Err(e) => {
                    eprintln!("[gamma] fetch error: {e}");
                    continue;
                }
            }
        }
    }
}

async fn handle_ws_event(
    ev: clob_ws::WsEvent,
    state: &mut MarketState,
    pool: &sqlx::SqlitePool,
    resolved: &mut bool,
    tg: Option<&TelegramConfig>,
    http: &reqwest::Client,
) {
    match ev {
        clob_ws::WsEvent::Connected => {
            println!("[ws] connected — token {}", &state.info.token_up[..16]);
        }
        clob_ws::WsEvent::BestBidAsk { best_bid, best_ask, spread, .. } => {
            state.book.best_bid = best_bid;
            state.book.best_ask = best_ask;
            state.book.spread = spread;
            if tui::print_status(state) { state.book.mark_printed(); }
            check_and_persist(state, pool).await;
        }
        clob_ws::WsEvent::Book { best_bid, best_ask, .. } => {
            state.book.best_bid = best_bid;
            state.book.best_ask = best_ask;
            state.book.spread = best_ask - best_bid;
            if tui::print_status(state) { state.book.mark_printed(); }
            check_and_persist(state, pool).await;
        }
        clob_ws::WsEvent::LastTradePrice { price, .. } => {
            state.book.last_trade = Some(price);
        }
        clob_ws::WsEvent::TickSizeChange { new_tick_size, .. } => {
            state.book.tick_size = new_tick_size;
            println!("[tick] size changed to {new_tick_size}");
        }
        clob_ws::WsEvent::MarketResolved { condition_id, winning_outcome, .. } => {
            let now = chrono::Utc::now().to_rfc3339();
            let market_end = state.info.end_date.to_rfc3339();

            let _ = db::resolve_alerts(pool, &condition_id, &winning_outcome).await;
            let _ = db::insert_market(pool, &condition_id, &market_end, &winning_outcome, &now).await;

            // Resolve sim trades and print results
            let trade_results = match db::resolve_trades(pool, &condition_id, &winning_outcome, &now).await {
                Ok(r) => { tui::print_resolution(&winning_outcome, &condition_id, &r); r }
                Err(e) => { eprintln!("[db] resolve_trades error: {e}"); tui::print_resolution(&winning_outcome, &condition_id, &[]); vec![] }
            };

            // Print and send lifetime P&L summary
            let pnl = db::pnl_summary(pool).await.ok();
            if let Some(ref s) = pnl { tui::print_pnl_summary(s); }

            // Telegram summary
            if let Some(tg) = tg {
                let msg = telegram::format_resolution(
                    &winning_outcome, &condition_id, &market_end, &trade_results, pnl.as_ref(),
                );
                tg.send(http, &msg).await;
            }

            *resolved = true;
        }
    }
}

/// Poll gamma REST API for market resolution every 10s until resolved.
/// Prints raw API data each attempt so progress is visible.
async fn poll_resolution(http: &reqwest::Client, condition_id: &str) -> String {
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        match gamma::fetch_resolution_raw(http, condition_id).await {
            Some((closed, ref prices, Some(ref outcome))) => {
                eprintln!("[resolution] attempt={attempt} closed={closed} outcomePrices={prices} → {outcome}");
                return outcome.clone();
            }
            Some((closed, ref prices, None)) => {
                eprintln!("[resolution] attempt={attempt} closed={closed} outcomePrices={prices} — not yet resolved, retrying in 10s...");
            }
            None => {
                eprintln!("[resolution] attempt={attempt} — fetch failed, retrying in 10s...");
            }
        }
        tokio::time::sleep(tokio::time::Duration::from_secs(10)).await;
    }
}

async fn check_and_persist(state: &mut MarketState, pool: &sqlx::SqlitePool) {
    state.book.record_price();
    let new_alerts = state.check_thresholds();
    if new_alerts.is_empty() {
        return;
    }

    let prev_len = state.alerts.len();
    persist_alerts(state, new_alerts, pool).await;

    // For each newly added alert, print it and open a sim trade
    for alert in state.alerts[prev_len..].iter() {
        tui::print_alert(alert);

        let entry_price = alert.prob; // best_ask at alert time, stored as prob
        let num_tokens = db::SIM_SIZE_USD / entry_price;

        match db::insert_trade(
            pool,
            alert.db_id,
            &state.info.condition_id,
            &state.info.end_date.to_rfc3339(),
            alert.direction.as_str(),
            alert.strategy_name,
            alert.threshold,
            entry_price,
            alert.seconds_left,
            &alert.fired_at.to_rfc3339(),
        )
        .await
        {
            Ok(_) => tui::print_trade_entry(alert, entry_price, num_tokens),
            Err(e) => eprintln!("[db] insert_trade error: {e}"),
        }
    }
}
