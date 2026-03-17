use std::collections::VecDeque;

use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

use crate::api::gamma::MarketInfo;

pub struct Strategy {
    pub name: &'static str,
    pub min_secs: f64,
    pub max_secs: f64,
    pub min_prob: f64,
    pub max_prob: f64,
}

pub const BTC_STRATEGIES: &[Strategy] = &[
    Strategy { name: "A", min_secs: 30.0, max_secs: 45.0, min_prob: 0.70, max_prob: 0.80 },
    Strategy { name: "B", min_secs: 20.0, max_secs: 30.0, min_prob: 0.70, max_prob: 0.80 },
    Strategy { name: "C", min_secs: 15.0, max_secs: 20.0, min_prob: 0.70, max_prob: 0.80 },
    Strategy { name: "D", min_secs: 20.0, max_secs: 30.0, min_prob: 0.80, max_prob: 0.90 },
    Strategy { name: "E", min_secs: 15.0, max_secs: 20.0, min_prob: 0.80, max_prob: 0.90 },
];

#[derive(Debug, Clone)]
pub struct BookState {
    pub best_bid: f64,
    pub best_ask: f64,
    pub spread: f64,
    pub last_trade: Option<f64>,
    pub tick_size: f64,
    /// last bid/ask we printed — used to suppress duplicate lines
    pub printed_bid: f64,
    pub printed_ask: f64,
    /// rolling price history for momentum calculation (last 60s)
    pub price_history: VecDeque<(DateTime<Utc>, f64)>,
}

impl Default for BookState {
    fn default() -> Self {
        Self {
            best_bid: 0.0,
            best_ask: 0.0,
            spread: 0.0,
            last_trade: None,
            tick_size: 0.01,
            printed_bid: -1.0,
            printed_ask: -1.0,
            price_history: VecDeque::new(),
        }
    }
}

impl BookState {
    /// Returns true if bid or ask changed since last print.
    pub fn price_changed(&self) -> bool {
        self.best_bid != self.printed_bid || self.best_ask != self.printed_ask
    }

    pub fn mark_printed(&mut self) {
        self.printed_bid = self.best_bid;
        self.printed_ask = self.best_ask;
    }

    /// Implied UP probability from the taker's perspective.
    pub fn implied_up(&self) -> f64 {
        self.best_ask
    }

    /// Implied DOWN probability from the taker's perspective.
    pub fn implied_down(&self) -> f64 {
        1.0 - self.best_bid
    }

    /// Record current implied_up price into rolling history, trim entries > 60s old.
    pub fn record_price(&mut self) {
        let now = Utc::now();
        let p = self.implied_up();
        if p == 0.0 { return; }
        self.price_history.push_back((now, p));
        let cutoff = now - chrono::Duration::seconds(60);
        while self.price_history.front().map(|(t, _)| *t < cutoff).unwrap_or(false) {
            self.price_history.pop_front();
        }
    }

    /// Rate of change of implied_up over the last `window_secs` seconds (prob/sec).
    /// Positive = price rising (more confident), negative = price falling.
    pub fn momentum_per_sec(&self, window_secs: i64) -> f64 {
        let now = Utc::now();
        let cutoff = now - chrono::Duration::seconds(window_secs);
        let oldest = self.price_history.iter().find(|(t, _)| *t >= cutoff);
        match oldest {
            Some((t, p)) => {
                let dt = (now - *t).num_milliseconds() as f64 / 1000.0;
                if dt < 1.0 { return 0.0; }
                (self.implied_up() - p) / dt
            }
            None => 0.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Alert {
    pub fired_at: chrono::DateTime<Utc>,
    pub direction: Direction,
    pub strategy_name: &'static str,
    pub threshold: f64,   // min_prob of the strategy band
    pub seconds_left: f64,
    pub prob: f64,
    pub momentum: f64,    // prob/sec over last 30s at alert time
    pub db_id: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Direction {
    Up,
    Down,
}

impl Direction {
    pub fn as_str(&self) -> &'static str {
        match self {
            Direction::Up => "UP",
            Direction::Down => "DOWN",
        }
    }
}

pub struct MarketState {
    pub info: MarketInfo,
    pub book: BookState,
    /// fired[strategy_idx][0=UP, 1=DOWN]
    pub fired: [[bool; 2]; 5],
    pub alerts: Vec<Alert>,
}

impl MarketState {
    pub fn new(info: MarketInfo) -> Self {
        Self {
            info,
            book: BookState::default(),
            fired: [[false; 2]; 5],
            alerts: Vec::new(),
        }
    }

    pub fn seconds_remaining(&self) -> f64 {
        (self.info.end_date - Utc::now()).num_milliseconds() as f64 / 1000.0
    }

    /// Check strategies and return any new alerts to persist.
    /// Returns Vec<(direction, strategy_index, prob)>
    pub fn check_thresholds(&mut self) -> Vec<(Direction, usize, f64)> {
        let secs = self.seconds_remaining();
        if secs < 0.0 {
            return vec![];
        }

        let mut new_alerts = Vec::new();

        for (i, strat) in BTC_STRATEGIES.iter().enumerate() {
            if secs < strat.min_secs || secs > strat.max_secs {
                continue;
            }

            let up = self.book.implied_up();
            if !self.fired[i][0] && up >= strat.min_prob && up < strat.max_prob {
                self.fired[i][0] = true;
                new_alerts.push((Direction::Up, i, up));
            }

            let down = self.book.implied_down();
            if !self.fired[i][1] && down >= strat.min_prob && down < strat.max_prob {
                self.fired[i][1] = true;
                new_alerts.push((Direction::Down, i, down));
            }
        }

        new_alerts
    }
}

/// Persist new alerts to DB and push to state.alerts.
pub async fn persist_alerts(
    state: &mut MarketState,
    new_alerts: Vec<(Direction, usize, f64)>,
    pool: &SqlitePool,
) {
    let secs = state.seconds_remaining();
    let market_end = state.info.end_date.to_rfc3339();
    let condition_id = state.info.condition_id.clone();
    let best_bid = state.book.best_bid;
    let best_ask = state.book.best_ask;
    let spread = state.book.spread;

    let momentum = state.book.momentum_per_sec(30);

    for (dir, strat_idx, prob) in new_alerts {
        let fired_at = Utc::now();
        let strat = &BTC_STRATEGIES[strat_idx];

        let db_id = crate::db::insert_alert(
            pool,
            &fired_at.to_rfc3339(),
            &market_end,
            &condition_id,
            dir.as_str(),
            strat.min_prob,
            secs,
            prob,
            best_bid,
            best_ask,
            spread,
            momentum,
        )
        .await
        .unwrap_or(-1);

        state.alerts.push(Alert {
            fired_at,
            direction: dir,
            strategy_name: strat.name,
            threshold: strat.min_prob,
            seconds_left: secs,
            prob,
            momentum,
            db_id,
        });
    }
}
