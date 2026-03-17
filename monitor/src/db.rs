use anyhow::Result;
use sqlx::{sqlite::SqlitePoolOptions, Row, SqlitePool};

pub async fn init(path: &str) -> Result<SqlitePool> {
    let url = format!("sqlite:{path}?mode=rwc");
    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect(&url)
        .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS alerts (
            id            INTEGER PRIMARY KEY AUTOINCREMENT,
            fired_at      TEXT    NOT NULL,
            market_end    TEXT    NOT NULL,
            condition_id  TEXT    NOT NULL,
            direction     TEXT    NOT NULL,
            threshold     REAL    NOT NULL,
            seconds_left  REAL    NOT NULL,
            prob          REAL    NOT NULL,
            best_bid      REAL    NOT NULL,
            best_ask      REAL    NOT NULL,
            spread        REAL    NOT NULL,
            outcome       TEXT,
            won           INTEGER
        )
        "#,
    )
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS markets (
            id            INTEGER PRIMARY KEY AUTOINCREMENT,
            condition_id  TEXT    NOT NULL UNIQUE,
            market_end    TEXT    NOT NULL,
            outcome       TEXT    NOT NULL,
            resolved_at   TEXT    NOT NULL
        )
        "#,
    )
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS trades (
            id            INTEGER PRIMARY KEY AUTOINCREMENT,
            alert_id      INTEGER,
            condition_id  TEXT    NOT NULL,
            market_end    TEXT    NOT NULL,
            direction     TEXT    NOT NULL,
            threshold     REAL    NOT NULL,
            entry_price   REAL    NOT NULL,
            size_usd      REAL    NOT NULL,
            num_tokens    REAL    NOT NULL,
            entered_at    TEXT    NOT NULL,
            seconds_left  REAL    NOT NULL,
            outcome       TEXT,
            payout_usd    REAL,
            pnl_usd       REAL,
            resolved_at   TEXT
        )
        "#,
    )
    .execute(&pool)
    .await?;

    // Migrations for existing DBs — ignore errors if column already exists
    let _ = sqlx::query("ALTER TABLE alerts ADD COLUMN momentum REAL NOT NULL DEFAULT 0.0")
        .execute(&pool)
        .await;
    let _ = sqlx::query("ALTER TABLE trades ADD COLUMN strategy TEXT NOT NULL DEFAULT ''")
        .execute(&pool)
        .await;

    Ok(pool)
}

// ── Alerts ────────────────────────────────────────────────────────────────────

pub async fn insert_alert(
    pool: &SqlitePool,
    fired_at: &str,
    market_end: &str,
    condition_id: &str,
    direction: &str,
    threshold: f64,
    seconds_left: f64,
    prob: f64,
    best_bid: f64,
    best_ask: f64,
    spread: f64,
    momentum: f64,
) -> Result<i64> {
    let result = sqlx::query(
        r#"
        INSERT INTO alerts
            (fired_at, market_end, condition_id, direction, threshold,
             seconds_left, prob, best_bid, best_ask, spread, momentum)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(fired_at)
    .bind(market_end)
    .bind(condition_id)
    .bind(direction)
    .bind(threshold)
    .bind(seconds_left)
    .bind(prob)
    .bind(best_bid)
    .bind(best_ask)
    .bind(spread)
    .bind(momentum)
    .execute(pool)
    .await?;

    Ok(result.last_insert_rowid())
}

pub async fn resolve_alerts(
    pool: &SqlitePool,
    condition_id: &str,
    outcome: &str,
) -> Result<()> {
    sqlx::query(
        r#"
        UPDATE alerts
        SET outcome = ?,
            won     = CASE WHEN direction = ? THEN 1 ELSE 0 END
        WHERE condition_id = ? AND outcome IS NULL
        "#,
    )
    .bind(outcome)
    .bind(outcome)
    .bind(condition_id)
    .execute(pool)
    .await?;
    Ok(())
}

// ── Markets ───────────────────────────────────────────────────────────────────

pub async fn insert_market(
    pool: &SqlitePool,
    condition_id: &str,
    market_end: &str,
    outcome: &str,
    resolved_at: &str,
) -> Result<()> {
    sqlx::query(
        r#"
        INSERT OR IGNORE INTO markets (condition_id, market_end, outcome, resolved_at)
        VALUES (?, ?, ?, ?)
        "#,
    )
    .bind(condition_id)
    .bind(market_end)
    .bind(outcome)
    .bind(resolved_at)
    .execute(pool)
    .await?;
    Ok(())
}

// ── Trades ────────────────────────────────────────────────────────────────────

pub const SIM_SIZE_USD: f64 = 10.0;
pub const TAKER_FEE: f64 = 0.02;

pub async fn insert_trade(
    pool: &SqlitePool,
    alert_id: i64,
    condition_id: &str,
    market_end: &str,
    direction: &str,
    strategy: &str,
    threshold: f64,
    entry_price: f64,
    seconds_left: f64,
    entered_at: &str,
) -> Result<i64> {
    let num_tokens = SIM_SIZE_USD / entry_price;
    let result = sqlx::query(
        r#"
        INSERT INTO trades
            (alert_id, condition_id, market_end, direction, strategy, threshold,
             entry_price, size_usd, num_tokens, entered_at, seconds_left)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(alert_id)
    .bind(condition_id)
    .bind(market_end)
    .bind(direction)
    .bind(strategy)
    .bind(threshold)
    .bind(entry_price)
    .bind(SIM_SIZE_USD)
    .bind(num_tokens)
    .bind(entered_at)
    .bind(seconds_left)
    .execute(pool)
    .await?;

    Ok(result.last_insert_rowid())
}

/// Resolve all open trades for a market, calculate payout and P&L.
pub async fn resolve_trades(
    pool: &SqlitePool,
    condition_id: &str,
    outcome: &str,
    resolved_at: &str,
) -> Result<Vec<TradeResult>> {
    // Fetch open trades for this market
    let rows = sqlx::query(
        r#"
        SELECT id, direction, strategy, entry_price, size_usd, num_tokens, threshold, seconds_left
        FROM trades
        WHERE condition_id = ? AND outcome IS NULL
        "#,
    )
    .bind(condition_id)
    .fetch_all(pool)
    .await?;

    let mut results = Vec::new();

    for row in &rows {
        let id: i64 = row.get("id");
        let direction: String = row.get("direction");
        let strategy: String = row.get("strategy");
        let entry_price: f64 = row.get("entry_price");
        let size_usd: f64 = row.get("size_usd");
        let num_tokens: f64 = row.get("num_tokens");
        let threshold: f64 = row.get("threshold");
        let seconds_left: f64 = row.get("seconds_left");

        let won = direction == outcome;
        let payout_usd = if won { num_tokens * (1.0 - TAKER_FEE) } else { 0.0 };
        let pnl_usd = payout_usd - size_usd;

        sqlx::query(
            r#"
            UPDATE trades
            SET outcome     = ?,
                payout_usd  = ?,
                pnl_usd     = ?,
                resolved_at = ?
            WHERE id = ?
            "#,
        )
        .bind(outcome)
        .bind(payout_usd)
        .bind(pnl_usd)
        .bind(resolved_at)
        .bind(id)
        .execute(pool)
        .await?;

        results.push(TradeResult {
            id,
            direction,
            strategy,
            threshold,
            entry_price,
            size_usd,
            payout_usd,
            pnl_usd,
            won,
            seconds_left,
        });
    }

    Ok(results)
}

/// Overall P&L summary across all resolved trades.
pub async fn pnl_summary(pool: &SqlitePool) -> Result<PnlSummary> {
    let row = sqlx::query(
        r#"
        SELECT
            COUNT(*)                                    AS total,
            SUM(CASE WHEN pnl_usd > 0 THEN 1 ELSE 0 END) AS wins,
            SUM(CASE WHEN pnl_usd < 0 THEN 1 ELSE 0 END) AS losses,
            COALESCE(SUM(pnl_usd), 0.0)                AS total_pnl,
            COALESCE(SUM(size_usd), 0.0)               AS total_invested
        FROM trades
        WHERE outcome IS NOT NULL
        "#,
    )
    .fetch_one(pool)
    .await?;

    let total: i64 = row.get("total");
    let wins: i64 = row.get("wins");
    let losses: i64 = row.get("losses");
    let total_pnl: f64 = row.get("total_pnl");
    let total_invested: f64 = row.get("total_invested");

    let strat_rows = sqlx::query(
        r#"
        SELECT
            strategy,
            COUNT(*)                                      AS total,
            SUM(CASE WHEN pnl_usd > 0 THEN 1 ELSE 0 END) AS wins,
            SUM(CASE WHEN pnl_usd < 0 THEN 1 ELSE 0 END) AS losses,
            COALESCE(SUM(pnl_usd), 0.0)                  AS total_pnl
        FROM trades
        WHERE outcome IS NOT NULL
        GROUP BY strategy
        ORDER BY strategy
        "#,
    )
    .fetch_all(pool)
    .await?;

    let by_strategy = strat_rows
        .into_iter()
        .map(|r| {
            let t: i64 = r.get("total");
            let w: i64 = r.get("wins");
            StrategyPnl {
                strategy: r.get("strategy"),
                total: t,
                wins: w,
                losses: r.get("losses"),
                total_pnl: r.get("total_pnl"),
                win_rate: if t > 0 { w as f64 / t as f64 } else { 0.0 },
            }
        })
        .collect();

    Ok(PnlSummary {
        total,
        wins,
        losses,
        total_pnl,
        total_invested,
        win_rate: if total > 0 { wins as f64 / total as f64 } else { 0.0 },
        by_strategy,
    })
}

#[derive(Debug)]
pub struct TradeResult {
    pub id: i64,
    pub direction: String,
    pub strategy: String,
    pub threshold: f64,
    pub entry_price: f64,
    pub size_usd: f64,
    pub payout_usd: f64,
    pub pnl_usd: f64,
    pub won: bool,
    pub seconds_left: f64,
}

#[derive(Debug)]
pub struct PnlSummary {
    pub total: i64,
    pub wins: i64,
    pub losses: i64,
    pub total_pnl: f64,
    pub total_invested: f64,
    pub win_rate: f64,
    pub by_strategy: Vec<StrategyPnl>,
}

#[derive(Debug)]
pub struct StrategyPnl {
    pub strategy: String,
    pub total: i64,
    pub wins: i64,
    pub losses: i64,
    pub total_pnl: f64,
    pub win_rate: f64,
}
