# Polymarket 5-Minute Crypto Markets — Research Notes

## Overview

**Market URL:** https://polymarket.com/crypto/5M

Binary UP/DOWN markets for BTC, ETH, SOL that settle every 5 minutes.
Goal: identify high-probability late entries and evaluate systematic trading edge.

---

## API Endpoints

| Purpose | Endpoint |
|---|---|
| Series metadata | `https://gamma-api.polymarket.com/series?slug={slug}` |
| Events (batch) | `https://gamma-api.polymarket.com/events?id=...` |
| Market detail | `https://gamma-api.polymarket.com/markets/{id}` |
| Price history | prices-history endpoint (no guaranteed second-level sampling) |
| Trades | trades endpoint |

**Series slugs:**
- `btc-up-or-down-5m`
- `eth-up-or-down-5m`
- `sol-up-or-down-5m`

---

## Backtest Methodology

- **Probability proxy:** last available price point before T seconds remaining (token price = implied probability in binary markets)
- **Win/loss:** determined by `outcomePrices` = 1 or 0 on settled markets
- **Filter:** only markets with real volume and a recoverable price history are included
- **Time windows tested:** 90s, 60s, 45s, 30s remaining

---

## Backtest Results

### Combined (BTC + ETH + SOL)

| Time Remaining | Threshold | Win Rate | Sample Count |
|---|---|---|---|
| 90s | >70% | 87.31% | 2,474 |
| 90s | >80% | 90.98% | 1,808 |
| 90s | >90% | 96.62% | 1,007 |
| 60s | >70% | 87.55% | 2,506 |
| 60s | >80% | 91.16% | 1,856 |
| 60s | >90% | 96.47% | 1,048 |
| 45s | >70% | 88.21% | 2,570 |
| 45s | >80% | 91.43% | 1,948 |
| 45s | >90% | 96.36% | 1,182 |
| 30s | >70% | 92.06% | 2,923 |
| 30s | >80% | 93.98% | 2,474 |
| 30s | >90% | 96.77% | 1,855 |

### BTC Only

| Time Remaining | >70% | >80% | >90% |
|---|---|---|---|
| 90s | 87.27% | 91.24% | 97.03% |
| 60s | 87.40% | 91.48% | 96.76% |
| 45s | 88.34% | 91.47% | 96.26% |
| 30s | 92.01% | 93.54% | 96.35% |

### ETH Only

| Time Remaining | >70% | >80% | >90% |
|---|---|---|---|
| 90s | 87.76% | 90.80% | 96.42% |
| 60s | 87.99% | 91.00% | 96.15% |
| 45s | 88.48% | 91.46% | 96.43% |
| 30s | 92.02% | 94.25% | 96.96% |

### SOL Only

| Time Remaining | >70% | >80% | >90% |
|---|---|---|---|
| 90s | 86.90% | 90.74% | 96.21% |
| 60s | 87.37% | 90.78% | 96.32% |
| 45s | 87.71% | 91.32% | 96.49% |
| 30s | 92.21% | 94.51% | 97.33% |

---

## Key Takeaways

1. **Closer to settlement = higher win rate** — the market probability becomes more reliable as time runs out
2. **Best signal:** 30s remaining + >90% threshold → ~96.77% combined win rate (1,855 samples)
3. **Consistent across assets** — BTC/ETH/SOL show similar patterns, SOL slightly stronger at 30s
4. **Sample sizes are meaningful** — even the tightest filter (>90% at 90s) has ~1,000 samples

---

## Planned Build

### Phase 1 — Scripts
- `polymarket_backtest.py` — full historical backtest
- `polymarket_incremental_update.py` — weekly cache + new settled markets only (avoids re-running full history)
- `polymarket_weekly_report.py` — generates strategy table from accumulated results

### Phase 2 — EV Analysis
Two strategy output formats:
1. **Simple:** win rate table for direct trading reference
2. **Advanced:** net EV after fees and odds margin, with priority tiers:
   - EV ≥ 0.5
   - EV ≥ 0.8
   - EV ≥ 1.0

### Phase 3 — Live Scanner
- Monitor open 5-min markets in real time
- Alert when probability crosses threshold with N seconds remaining
- Weekly incremental updates to keep backtest current

---

## Notes on Data Limitations

- Polymarket `prices-history` does not guarantee second-level sampling — methodology uses "last available point before T seconds remaining" rather than exact interpolation
- Only markets with real volume and recoverable price history are included in backtest
- Incremental update approach needed to avoid API timeout on full re-backtest
