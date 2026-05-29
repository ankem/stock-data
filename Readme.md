# stock-data

Rust service that pulls quote data for a list of stocks from the Charles Schwab REST API and stores it in SQLite for downstream machine learning workflows.

## Requirements

- Rust (stable)
- Charles Schwab API OAuth access token

## Configuration

Environment variables:

- `SCHWAB_ACCESS_TOKEN` (required unless `--token` is passed)
- `SCHWAB_API_BASE_URL` (optional, defaults to `https://api.schwabapi.com`)

## Run

```bash
cargo run -- --symbols AAPL,MSFT,GOOG --db-path data/stocks.db
```

Or pass token as argument:

```bash
cargo run -- --symbols AAPL,MSFT --token "<oauth-access-token>"
```

## Database schema

Data is stored in SQLite table `stock_quotes`:

- `id` (INTEGER PK)
- `symbol` (TEXT)
- `quote_time` (TEXT, RFC3339)
- `fetched_at` (TEXT, RFC3339)
- `last_price` (REAL)
- `bid_price` (REAL)
- `ask_price` (REAL)
- `volume` (REAL)
- `raw_json` (TEXT)

This schema keeps normalized quote features plus original payload for feature engineering and reproducible ML pipelines.
