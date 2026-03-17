use crate::api::gamma::MarketInfo;
use crate::db::{PnlSummary, TradeResult};
use crate::monitor::{Alert, MarketState};

pub fn print_market_header(info: &MarketInfo) {
    let secs = (info.end_date - chrono::Utc::now()).num_milliseconds() as f64 / 1000.0;
    println!(
        "\n=== BTC 5m | ends {} UTC | {:.0}s remaining ===",
        info.end_date.format("%H:%M:%S"),
        secs.max(0.0)
    );
}

pub fn print_status(state: &MarketState) -> bool {
    let secs = state.seconds_remaining();
    if secs <= 0.0 {
        return false;
    }
    if state.book.best_ask == 0.0 && state.book.best_bid == 0.0 {
        return false;
    }
    if !state.book.price_changed() {
        return false;
    }
    let prec = if state.book.tick_size <= 0.001 { 3 } else { 2 };
    println!(
        "[{now}] {secs:>5.0}s left | UP ask={ask:.prec$} bid={bid:.prec$} | prob UP={up:.1}% DOWN={down:.1}% | spread={spread:.prec$}",
        now    = chrono::Utc::now().format("%H:%M:%S"),
        secs   = secs,
        ask    = state.book.best_ask,
        bid    = state.book.best_bid,
        up     = state.book.implied_up() * 100.0,
        down   = state.book.implied_down() * 100.0,
        spread = state.book.spread,
        prec   = prec,
    );
    true
}

pub fn print_alert(alert: &Alert) {
    let mom_sign = if alert.momentum >= 0.0 { "+" } else { "" };
    println!(
        "\n*** ALERT [{now}] {dir} strat={strat} | {lo:.0}-{hi:.0}% | prob={prob:.1}% | mom={sign}{mom:.4}/s | {secs:.0}s remaining ***",
        now   = alert.fired_at.format("%H:%M:%S"),
        dir   = alert.direction.as_str(),
        strat = alert.strategy_name,
        lo    = alert.threshold * 100.0,
        hi    = (alert.threshold + 0.10) * 100.0,
        prob  = alert.prob * 100.0,
        sign  = mom_sign,
        mom   = alert.momentum,
        secs  = alert.seconds_left,
    );
}

pub fn print_trade_entry(alert: &Alert, entry_price: f64, num_tokens: f64) {
    println!(
        "    [SIM] BUY {dir} strat={strat} @ {price:.3} | ${size:.2} → {tokens:.3} tokens\n",
        dir   = alert.direction.as_str(),
        strat = alert.strategy_name,
        price = entry_price,
        size  = crate::db::SIM_SIZE_USD,
        tokens = num_tokens,
    );
}

pub fn print_resolution(outcome: &str, condition_id: &str, trades: &[TradeResult]) {
    println!(
        "\n--- RESOLVED: {outcome} | market={cid} ---",
        cid = &condition_id[..12],
    );

    if trades.is_empty() {
        println!("    no sim trades this market\n");
        return;
    }

    for t in trades {
        let result = if t.won { "WIN " } else { "LOSS" };
        let sign = if t.pnl_usd >= 0.0 { "+" } else { "" };
        println!(
            "    [SIM] {result} | {dir} strat={strat} >{thresh:.0}% @ {entry:.3} | payout=${payout:.2} | pnl={sign}${pnl:.2} | entry {secs:.0}s before close",
            dir    = t.direction,
            strat  = t.strategy,
            thresh = t.threshold * 100.0,
            entry  = t.entry_price,
            payout = t.payout_usd,
            pnl    = t.pnl_usd,
            secs   = t.seconds_left,
        );
    }
    println!();
}

pub fn print_pnl_summary(s: &PnlSummary) {
    if s.total == 0 {
        return;
    }
    let sign = if s.total_pnl >= 0.0 { "+" } else { "" };
    println!(
        "=== SIM P&L | trades={total} | {wins}W/{losses}L | win_rate={wr:.1}% | total_pnl={sign}${pnl:.2} | invested=${inv:.2} ===",
        total  = s.total,
        wins   = s.wins,
        losses = s.losses,
        wr     = s.win_rate * 100.0,
        pnl    = s.total_pnl,
        inv    = s.total_invested,
    );
    for st in &s.by_strategy {
        let label = if st.strategy.is_empty() { "?" } else { &st.strategy };
        let sign = if st.total_pnl >= 0.0 { "+" } else { "" };
        println!(
            "    strat={strat} | {total:>3} trades | {wins}W/{losses}L | wr={wr:.1}% | pnl={sign}${pnl:.2}",
            strat  = label,
            total  = st.total,
            wins   = st.wins,
            losses = st.losses,
            wr     = st.win_rate * 100.0,
            pnl    = st.total_pnl,
        );
    }
    println!();
}
