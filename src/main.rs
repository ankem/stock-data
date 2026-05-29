use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, TimeZone, Utc};
use clap::Parser;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION};
use rusqlite::{params, Connection};
use serde_json::Value;
use std::{fs, path::Path};

#[derive(Debug, Parser)]
#[command(
    name = "stock-data",
    about = "Fetch stock quotes from Charles Schwab API and store in SQLite"
)]
struct Cli {
    /// Comma-separated list of stock symbols (e.g. AAPL,MSFT,GOOG)
    #[arg(long, value_delimiter = ',', required = true)]
    symbols: Vec<String>,

    /// Charles Schwab OAuth access token
    #[arg(long, env = "SCHWAB_ACCESS_TOKEN")]
    token: String,

    /// SQLite database path
    #[arg(long, default_value = "data/stocks.db")]
    db_path: String,

    /// Schwab API base URL
    #[arg(long, env = "SCHWAB_API_BASE_URL", default_value = "https://api.schwabapi.com")]
    api_base_url: String,
}

#[derive(Debug)]
struct QuoteRecord {
    symbol: String,
    quote_time: DateTime<Utc>,
    last_price: Option<f64>,
    bid_price: Option<f64>,
    ask_price: Option<f64>,
    volume: Option<f64>,
    raw_json: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let clean_symbols = normalize_symbols(cli.symbols)?;

    let payload = fetch_quotes(&cli.api_base_url, &cli.token, &clean_symbols).await?;
    let fetched_at = Utc::now();
    let records = extract_records(&payload, fetched_at)?;

    persist_records(&cli.db_path, fetched_at, &records)?;

    println!(
        "Stored {} quote(s) in {}",
        records.len(),
        Path::new(&cli.db_path).display()
    );

    Ok(())
}

fn normalize_symbols(symbols: Vec<String>) -> Result<Vec<String>> {
    let normalized: Vec<String> = symbols
        .into_iter()
        .map(|s| s.trim().to_uppercase())
        .filter(|s| !s.is_empty())
        .collect();

    if normalized.is_empty() {
        return Err(anyhow!("At least one stock symbol is required"));
    }

    Ok(normalized)
}

async fn fetch_quotes(base_url: &str, token: &str, symbols: &[String]) -> Result<Value> {
    let joined_symbols = symbols.join(",");
    let symbols_query = urlencoding::encode(&joined_symbols);
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}/marketdata/v1/quotes?symbols={symbols_query}");

    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_str(&("Bearer ".to_owned() + token))
            .context("Failed to create authorization header")?,
    );

    let client = reqwest::Client::new();
    let response = client
        .get(url)
        .headers(headers)
        .send()
        .await
        .context("Failed to call Schwab quotes API")?;

    let status = response.status();
    if !status.is_success() {
        let body = response
            .text()
            .await
            .unwrap_or_else(|_| "<unable to read response body>".to_string());
        return Err(anyhow!(
            "Schwab API request failed with status {}: {}",
            status,
            body
        ));
    }

    response
        .json::<Value>()
        .await
        .context("Failed to parse Schwab API response as JSON")
}

fn extract_records(payload: &Value, default_time: DateTime<Utc>) -> Result<Vec<QuoteRecord>> {
    let object = payload
        .as_object()
        .ok_or_else(|| anyhow!("Expected Schwab API response to be a JSON object"))?;

    let mut records = Vec::with_capacity(object.len());

    for (symbol, data) in object {
        let quote = data.get("quote").unwrap_or(data);

        let quote_time = parse_quote_time(quote)
            .or_else(|| parse_quote_time(data))
            .unwrap_or(default_time);

        let record = QuoteRecord {
            symbol: symbol.to_uppercase(),
            quote_time,
            last_price: get_f64(quote, &["lastPrice", "mark", "closePrice"]),
            bid_price: get_f64(quote, &["bidPrice", "bid"]),
            ask_price: get_f64(quote, &["askPrice", "ask"]),
            volume: get_f64(quote, &["totalVolume", "volume"]),
            raw_json: serde_json::to_string(data).context("Failed to serialize quote JSON")?,
        };

        records.push(record);
    }

    if records.is_empty() {
        return Err(anyhow!(
            "No quote records were returned for the requested symbols"
        ));
    }

    Ok(records)
}

fn parse_quote_time(source: &Value) -> Option<DateTime<Utc>> {
    let ts_millis = get_i64(source, &["quoteTimeInLong", "tradeTimeInLong", "quoteTime"])?;

    if ts_millis > 1_000_000_000_000 {
        Utc.timestamp_millis_opt(ts_millis).single()
    } else {
        Utc.timestamp_opt(ts_millis, 0).single()
    }
}

fn get_f64(source: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|k| source.get(k)?.as_f64())
}

fn get_i64(source: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| source.get(k)?.as_i64())
}

fn persist_records(db_path: &str, fetched_at: DateTime<Utc>, records: &[QuoteRecord]) -> Result<()> {
    if let Some(parent) = Path::new(db_path).parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create DB directory {}", parent.display()))?;
        }
    }

    let mut conn = Connection::open(db_path)
        .with_context(|| format!("Failed to open SQLite DB at {db_path}"))?;

    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS stock_quotes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            symbol TEXT NOT NULL,
            quote_time TEXT NOT NULL,
            fetched_at TEXT NOT NULL,
            last_price REAL,
            bid_price REAL,
            ask_price REAL,
            volume REAL,
            raw_json TEXT NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_stock_quotes_symbol_time
            ON stock_quotes(symbol, quote_time);
        ",
    )
    .context("Failed to initialize database schema")?;

    let tx = conn
        .transaction()
        .context("Failed to create database transaction")?;

    {
        let mut stmt = tx
            .prepare(
                "
                INSERT INTO stock_quotes (
                    symbol,
                    quote_time,
                    fetched_at,
                    last_price,
                    bid_price,
                    ask_price,
                    volume,
                    raw_json
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                ",
            )
            .context("Failed to prepare insert statement")?;

        for record in records {
            stmt.execute(params![
                record.symbol,
                record.quote_time.to_rfc3339(),
                fetched_at.to_rfc3339(),
                record.last_price,
                record.bid_price,
                record.ask_price,
                record.volume,
                record.raw_json,
            ])
            .context("Failed to insert quote record")?;
        }
    }

    tx.commit().context("Failed to commit database transaction")?;

    Ok(())
}
