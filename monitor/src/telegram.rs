use crate::db::{PnlSummary, TradeResult};

pub struct TelegramConfig {
    pub token: String,
    pub chat_id: String,
}

impl TelegramConfig {
    pub fn from_env() -> Option<Self> {
        // Accept either TGAPI or TELEGRAM_BOT_TOKEN for the token
        let token = std::env::var("TGAPI")
            .or_else(|_| std::env::var("TELEGRAM_BOT_TOKEN"))
            .ok()?;
        let chat_id = std::env::var("TELEGRAM_CHAT_ID").ok()?;
        Some(Self { token, chat_id })
    }

    pub async fn send(&self, client: &reqwest::Client, text: &str) {
        let url = format!("https://api.telegram.org/bot{}/sendMessage", self.token);
        match client
            .post(&url)
            .json(&serde_json::json!({ "chat_id": &self.chat_id, "text": text }))
            .send()
            .await
        {
            Err(e) => eprintln!("[telegram] request error: {e}"),
            Ok(resp) if !resp.status().is_success() => {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                eprintln!("[telegram] API error {status}: {body}");
            }
            Ok(_) => {}
        }
    }
}

pub fn format_resolution(
    outcome: &str,
    condition_id: &str,
    market_end: &str,
    trades: &[TradeResult],
    summary: Option<&PnlSummary>,
) -> String {
    let mut msg = format!(
        "BTC 5m resolved: {outcome}\nMarket: {cid}  end {end}\n",
        cid = &condition_id[..12],
        end = &market_end[11..19],  // HH:MM:SS from RFC3339
    );

    if trades.is_empty() {
        msg.push_str("\nNo trades this market.");
    } else {
        msg.push_str(&format!("\nTrades ({}):\n", trades.len()));
        let mut market_pnl = 0.0_f64;
        for t in trades {
            let result = if t.won { "WIN" } else { "LOSS" };
            let sign = if t.pnl_usd >= 0.0 { "+" } else { "" };
            msg.push_str(&format!(
                "  [{strat}] {dir} {lo:.0}-{hi:.0}%  entry {entry:.3}  {secs:.0}s before close\n  → {result}  payout ${payout:.2}  pnl {sign}${pnl:.2}\n",
                strat  = t.strategy,
                dir    = t.direction,
                lo     = t.threshold * 100.0,
                hi     = (t.threshold + 0.10) * 100.0,
                entry  = t.entry_price,
                secs   = t.seconds_left,
                payout = t.payout_usd,
                pnl    = t.pnl_usd,
            ));
            market_pnl += t.pnl_usd;
        }
        let sign = if market_pnl >= 0.0 { "+" } else { "" };
        msg.push_str(&format!("\nMarket P&L: {sign}${market_pnl:.2}"));
    }

    if let Some(s) = summary {
        if s.total > 0 {
            let sign = if s.total_pnl >= 0.0 { "+" } else { "" };
            msg.push_str(&format!(
                "\n\nLifetime: {w}W/{l}L ({wr:.0}%)  total {sign}${pnl:.2}",
                w   = s.wins,
                l   = s.losses,
                wr  = s.win_rate * 100.0,
                pnl = s.total_pnl,
            ));
            if !s.by_strategy.is_empty() {
                msg.push_str("\nBy strategy:");
                for st in &s.by_strategy {
                    let label = if st.strategy.is_empty() { "?" } else { &st.strategy };
                    let sign = if st.total_pnl >= 0.0 { "+" } else { "" };
                    msg.push_str(&format!(
                        "\n  [{label}] {w}W/{l}L ({wr:.0}%)  {sign}${pnl:.2}",
                        w   = st.wins,
                        l   = st.losses,
                        wr  = st.win_rate * 100.0,
                        pnl = st.total_pnl,
                    ));
                }
            }
        }
    }

    msg
}
