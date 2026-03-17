#!/usr/bin/env python3
"""
ml.py — Analyse trade history from polymarket.db and find profitable
probability bands + time windows for BTC 5m markets.

Usage:
    python3 ml.py [--db polymarket.db] [--min-samples 5]

Dependencies:
    pip install pandas tabulate
"""

import argparse
import sqlite3
import sys

import pandas as pd

# ── Config ────────────────────────────────────────────────────────────────────

PROB_BINS  = [0.50, 0.60, 0.70, 0.75, 0.80, 0.85, 0.90, 0.95, 1.00]
TIME_BINS  = [0, 15, 20, 30, 45, 60, 90, 120]
SIM_SIZE   = 10.0   # USD per trade (must match db.rs SIM_SIZE_USD)
TAKER_FEE  = 0.02   # must match db.rs TAKER_FEE

# ── Load data ─────────────────────────────────────────────────────────────────

def load(db_path: str) -> pd.DataFrame:
    con = sqlite3.connect(db_path)
    df = pd.read_sql_query(
        """
        SELECT
            t.direction,
            t.threshold,
            t.entry_price,
            t.seconds_left,
            t.pnl_usd,
            t.payout_usd,
            t.size_usd,
            CASE WHEN t.direction = t.outcome THEN 1 ELSE 0 END AS won,
            t.condition_id,
            COALESCE(a.spread,   0.0) AS spread,
            COALESCE(a.momentum, 0.0) AS momentum
        FROM trades t
        LEFT JOIN alerts a ON t.alert_id = a.id
        WHERE t.outcome IS NOT NULL
        """,
        con,
    )
    con.close()
    if df.empty:
        print("No resolved trades found in DB. Run the monitor for a while first.")
        sys.exit(0)
    n_with_mom = (df["momentum"] != 0.0).sum()
    print(f"Loaded {len(df)} resolved trades across {df['condition_id'].nunique()} markets.")
    print(f"  {n_with_mom}/{len(df)} trades have spread+momentum data.\n")
    return df


# ── Feature engineering ───────────────────────────────────────────────────────

def add_bins(df: pd.DataFrame) -> pd.DataFrame:
    df = df.copy()
    df["prob_bin"] = pd.cut(df["entry_price"], bins=PROB_BINS, right=False)
    df["time_bin"] = pd.cut(df["seconds_left"], bins=TIME_BINS, right=False)
    return df.dropna(subset=["prob_bin", "time_bin"])


# ── Analysis ──────────────────────────────────────────────────────────────────

def analyse(df: pd.DataFrame, min_samples: int) -> pd.DataFrame:
    grp = (
        df.groupby(["prob_bin", "time_bin"], observed=True)
        .agg(
            trades     = ("pnl_usd", "count"),
            wins       = ("won",     "sum"),
            total_pnl  = ("pnl_usd", "sum"),
            avg_pnl    = ("pnl_usd", "mean"),
            avg_entry  = ("entry_price", "mean"),
        )
        .reset_index()
    )
    grp["win_rate"] = grp["wins"] / grp["trades"]
    # Theoretical EV given observed win rate and average entry price
    # EV per $10 = win_rate * (SIM_SIZE / avg_entry) * (1 - TAKER_FEE) - SIM_SIZE
    grp["ev_per_trade"] = (
        grp["win_rate"] * (SIM_SIZE / grp["avg_entry"]) * (1.0 - TAKER_FEE) - SIM_SIZE
    )
    grp = grp[grp["trades"] >= min_samples].copy()
    grp = grp.sort_values("ev_per_trade", ascending=False)
    return grp


# ── Heatmap (ASCII) ───────────────────────────────────────────────────────────

def print_heatmap(df: pd.DataFrame, value_col: str, title: str):
    try:
        pivot = df.pivot_table(
            index="prob_bin", columns="time_bin", values=value_col, aggfunc="mean"
        )
    except Exception:
        return

    print(f"\n── {title} ──")
    print(pivot.to_string(float_format=lambda x: f"{x:+.3f}"))


# ── Recommendations ───────────────────────────────────────────────────────────

def print_recommendations(grp: pd.DataFrame, top_n: int = 10):
    print("=" * 70)
    print(f"TOP {top_n} (prob_band × time_window) by EV per $10 trade")
    print("=" * 70)
    top = grp.head(top_n)[
        ["prob_bin", "time_bin", "trades", "wins", "win_rate", "avg_entry", "ev_per_trade", "total_pnl"]
    ].copy()
    top["win_rate"] = (top["win_rate"] * 100).map("{:.1f}%".format)
    top["avg_entry"] = top["avg_entry"].map("{:.3f}".format)
    top["ev_per_trade"] = top["ev_per_trade"].map("${:+.3f}".format)
    top["total_pnl"] = top["total_pnl"].map("${:+.2f}".format)
    try:
        from tabulate import tabulate
        print(tabulate(top, headers="keys", tablefmt="simple", showindex=False))
    except ImportError:
        print(top.to_string(index=False))

    print()
    print("── Suggested BTC_STRATEGIES update ──")
    for _, row in grp.head(5).iterrows():
        prob_lo = row["prob_bin"].left
        prob_hi = row["prob_bin"].right
        time_lo = row["time_bin"].left
        time_hi = row["time_bin"].right
        ev      = row["ev_per_trade"]
        n       = int(row["trades"])
        wr      = row["win_rate"] * 100
        print(
            f"  Strategy {{ min_secs: {time_lo:.0f}, max_secs: {time_hi:.0f}, "
            f"min_prob: {prob_lo:.2f}, max_prob: {prob_hi:.2f} }}"
            f"  // EV=${ev:+.3f}  win={wr:.1f}%  n={n}"
        )


# ── Per-market drift ──────────────────────────────────────────────────────────

def print_market_pnl(df: pd.DataFrame):
    mkt = (
        df.groupby("condition_id")
        .agg(trades=("pnl_usd", "count"), pnl=("pnl_usd", "sum"))
        .sort_values("pnl", ascending=False)
    )
    print(f"\n── P&L by market (last {min(20, len(mkt))} shown) ──")
    print(mkt.head(20).to_string())


# ── Spread & momentum analysis ───────────────────────────────────────────────

def print_spread_momentum(df: pd.DataFrame):
    rich = df[df["momentum"] != 0.0].copy()
    if rich.empty:
        print("\n── Spread/momentum: no data yet (keep running the monitor) ──")
        return

    print(f"\n── Spread analysis (n={len(rich)}) ──")
    rich["spread_bin"] = pd.cut(rich["spread"], bins=[0, 0.01, 0.02, 0.03, 0.05, 0.10, 1.0], right=False)
    sp = (
        rich.groupby("spread_bin", observed=True)
        .agg(trades=("won", "count"), win_rate=("won", "mean"), avg_pnl=("pnl_usd", "mean"))
        .dropna()
    )
    sp["win_rate"] = (sp["win_rate"] * 100).map("{:.1f}%".format)
    sp["avg_pnl"]  = sp["avg_pnl"].map("${:+.3f}".format)
    try:
        from tabulate import tabulate
        print(tabulate(sp, headers="keys", tablefmt="simple"))
    except ImportError:
        print(sp.to_string())

    print(f"\n── Momentum analysis (n={len(rich)}) ──")
    rich["mom_bin"] = pd.cut(
        rich["momentum"],
        bins=[-1.0, -0.005, -0.001, 0.001, 0.005, 0.01, 1.0],
        right=False,
        labels=["strong↓", "mild↓", "flat", "mild↑", "strong↑", "surge↑"],
    )
    mo = (
        rich.groupby("mom_bin", observed=True)
        .agg(trades=("won", "count"), win_rate=("won", "mean"), avg_pnl=("pnl_usd", "mean"))
        .dropna()
    )
    mo["win_rate"] = (mo["win_rate"] * 100).map("{:.1f}%".format)
    mo["avg_pnl"]  = mo["avg_pnl"].map("${:+.3f}".format)
    try:
        from tabulate import tabulate
        print(tabulate(mo, headers="keys", tablefmt="simple"))
    except ImportError:
        print(mo.to_string())

    # Correlation quick-look
    corr_spread = rich["spread"].corr(rich["won"])
    corr_mom    = rich["momentum"].corr(rich["won"])
    print(f"\n  Pearson r(spread → won) : {corr_spread:+.3f}")
    print(f"  Pearson r(momentum → won): {corr_mom:+.3f}")
    print("  (positive momentum = prob rising = more likely to win)")


# ── Entry-point ───────────────────────────────────────────────────────────────

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--db",          default="polymarket.db", help="Path to SQLite DB")
    parser.add_argument("--min-samples", default=5, type=int,     help="Min trades per cell")
    parser.add_argument("--top",         default=10, type=int,    help="Top N strategies to show")
    args = parser.parse_args()

    df   = load(args.db)
    df   = add_bins(df)
    grp  = analyse(df, args.min_samples)

    if grp.empty:
        print(f"No cells have >= {args.min_samples} samples yet. Keep collecting data.")
        print(f"Current distribution:")
        print(df.groupby(["prob_bin", "time_bin"], observed=True).size().to_string())
        sys.exit(0)

    print_recommendations(grp, top_n=args.top)
    print_heatmap(grp, "ev_per_trade",  "EV per $10 trade (prob × time)")
    print_heatmap(grp, "win_rate",      "Win rate (prob × time)")
    print_spread_momentum(df)
    print_market_pnl(df)

    print(f"\nTotal trades analysed : {len(df)}")
    print(f"Total P&L             : ${df['pnl_usd'].sum():+.2f}")
    print(f"Overall win rate      : {df['won'].mean()*100:.1f}%")


if __name__ == "__main__":
    main()
