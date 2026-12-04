//! Load generator for the facecheck API.
//!
//! Runs several measured rounds against `POST /v1/verify` (or `/v1/detect`) with a fixed number
//! of concurrent clients and prints throughput and latency percentiles. A 503 or 429 answer is
//! waited out (as `Retry-After` says) and the request is repeated; such answers are counted
//! apart and never end up in the latency numbers.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use bytes::Bytes;
use clap::{Parser, ValueEnum};
use reqwest::multipart::{Form, Part};
use reqwest::{Client, StatusCode};

#[derive(Clone, Copy, ValueEnum)]
enum Endpoint {
    Verify,
    Detect,
}

#[derive(Parser)]
#[command(about = "Load generator for the facecheck API")]
struct Args {
    /// Base URL of the service, for example the one printed by your compose setup.
    #[arg(long, env = "FACECHECK_URL")]
    url: String,
    /// API key of a client.
    #[arg(long, env = "FACECHECK_API_KEY", hide_env_values = true)]
    api_key: String,
    /// First image (the only one for `detect`).
    #[arg(long)]
    image1: PathBuf,
    /// Second image (for `verify`).
    #[arg(long)]
    image2: Option<PathBuf>,
    #[arg(long, value_enum, default_value = "verify")]
    endpoint: Endpoint,
    /// Concurrent clients.
    #[arg(long, default_value_t = 16)]
    concurrency: usize,
    /// Seconds per measured round.
    #[arg(long, default_value_t = 15)]
    duration: u64,
    /// Measured rounds; the median is reported.
    #[arg(long, default_value_t = 3)]
    rounds: usize,
    /// Seconds of unmeasured warm-up before the first round.
    #[arg(long, default_value_t = 3)]
    warmup: u64,
}

#[derive(Default)]
struct Outcome {
    latencies_ms: Vec<f64>,
    errors: usize,
    busy: usize,
}

struct RoundStats {
    ok: usize,
    errors: usize,
    busy: usize,
    throughput: f64,
    mean_ms: f64,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
}

/// `p` in 0..=1 on an ascending slice (nearest rank).
fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let rank = (p * sorted.len() as f64).ceil().max(1.0) as usize;
    sorted[rank.min(sorted.len()) - 1]
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    percentile(&sorted, 0.5)
}

fn summarize(outcomes: Vec<Outcome>, elapsed: Duration) -> RoundStats {
    let mut latencies: Vec<f64> = Vec::new();
    let (mut errors, mut busy) = (0, 0);
    for outcome in outcomes {
        latencies.extend(outcome.latencies_ms);
        errors += outcome.errors;
        busy += outcome.busy;
    }
    latencies.sort_by(f64::total_cmp);
    let ok = latencies.len();
    RoundStats {
        ok,
        errors,
        busy,
        throughput: ok as f64 / elapsed.as_secs_f64(),
        mean_ms: latencies.iter().sum::<f64>() / ok.max(1) as f64,
        p50_ms: percentile(&latencies, 0.50),
        p95_ms: percentile(&latencies, 0.95),
        p99_ms: percentile(&latencies, 0.99),
    }
}

struct Target {
    client: Client,
    endpoint_url: String,
    api_key: String,
    kind: Endpoint,
    image1: Bytes,
    image2: Option<Bytes>,
}

impl Target {
    fn form(&self) -> anyhow::Result<Form> {
        let part = |data: &Bytes| -> anyhow::Result<Part> {
            Ok(Part::bytes(data.to_vec())
                .file_name("image")
                .mime_str("application/octet-stream")?)
        };
        Ok(match self.kind {
            Endpoint::Detect => Form::new().part("image", part(&self.image1)?),
            Endpoint::Verify => {
                let second = self.image2.as_ref().context("verify needs --image2")?;
                Form::new()
                    .part("image1", part(&self.image1)?)
                    .part("image2", part(second)?)
            }
        })
    }

    async fn once(&self) -> anyhow::Result<(StatusCode, Option<u64>)> {
        let response = self
            .client
            .post(&self.endpoint_url)
            .header("X-API-Key", &self.api_key)
            .multipart(self.form()?)
            .send()
            .await?;
        let status = response.status();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        // Read the body so the connection can be reused.
        let _ = response.bytes().await?;
        Ok((status, retry_after))
    }
}

async fn worker(target: &Target, deadline: Instant) -> Outcome {
    let mut outcome = Outcome::default();
    while Instant::now() < deadline {
        let started = Instant::now();
        match target.once().await {
            Ok((status, _)) if status.is_success() => {
                outcome
                    .latencies_ms
                    .push(started.elapsed().as_secs_f64() * 1000.0);
            }
            Ok((StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS, retry)) => {
                outcome.busy += 1;
                tokio::time::sleep(Duration::from_secs(retry.unwrap_or(1).min(5))).await;
            }
            Ok(_) | Err(_) => outcome.errors += 1,
        }
    }
    outcome
}

async fn run_round(
    target: &std::sync::Arc<Target>,
    concurrency: usize,
    seconds: u64,
) -> (Vec<Outcome>, Duration) {
    let started = Instant::now();
    let deadline = started + Duration::from_secs(seconds);
    let handles: Vec<_> = (0..concurrency)
        .map(|_| {
            let target = target.clone();
            tokio::spawn(async move { worker(&target, deadline).await })
        })
        .collect();
    let mut outcomes = Vec::new();
    for handle in handles {
        if let Ok(outcome) = handle.await {
            outcomes.push(outcome);
        }
    }
    (outcomes, started.elapsed())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    if args.concurrency == 0 || args.rounds == 0 || args.duration == 0 {
        bail!("concurrency, rounds and duration must be at least 1");
    }
    let image1 = Bytes::from(
        tokio::fs::read(&args.image1)
            .await
            .context("cannot read --image1")?,
    );
    let image2 = match &args.image2 {
        Some(path) => Some(Bytes::from(
            tokio::fs::read(path)
                .await
                .context("cannot read --image2")?,
        )),
        None => None,
    };
    let path = match args.endpoint {
        Endpoint::Verify => "/v1/verify",
        Endpoint::Detect => "/v1/detect",
    };
    let target = std::sync::Arc::new(Target {
        client: Client::builder()
            .pool_max_idle_per_host(args.concurrency)
            .build()?,
        endpoint_url: format!("{}{path}", args.url.trim_end_matches('/')),
        api_key: args.api_key,
        kind: args.endpoint,
        image1,
        image2,
    });

    // One request first: a wrong URL or key should fail loudly, not as a run of "errors".
    let (status, _) = target.once().await.context("the first request failed")?;
    if !status.is_success() {
        bail!("the first request answered {status}, check the URL, the key and the images");
    }
    if args.warmup > 0 {
        run_round(&target, args.concurrency, args.warmup).await;
    }

    println!(
        "{} clients, {} s per round, {path}",
        args.concurrency, args.duration
    );
    let mut throughputs = Vec::new();
    let mut p95s = Vec::new();
    for round in 1..=args.rounds {
        let (outcomes, elapsed) = run_round(&target, args.concurrency, args.duration).await;
        let stats = summarize(outcomes, elapsed);
        println!(
            "round {round}: {:7.2} req/s | mean {:7.1} ms | p50 {:7.1} | p95 {:7.1} | p99 {:7.1} | ok {} busy {} errors {}",
            stats.throughput,
            stats.mean_ms,
            stats.p50_ms,
            stats.p95_ms,
            stats.p99_ms,
            stats.ok,
            stats.busy,
            stats.errors
        );
        throughputs.push(stats.throughput);
        p95s.push(stats.p95_ms);
    }
    println!(
        "median: {:.2} req/s, p95 {:.1} ms",
        median(&throughputs),
        median(&p95s)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_use_the_nearest_rank() {
        let values: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&values, 0.50), 50.0);
        assert_eq!(percentile(&values, 0.95), 95.0);
        assert_eq!(percentile(&values, 0.99), 99.0);
        assert_eq!(percentile(&values, 1.0), 100.0);
        assert_eq!(percentile(&[7.0], 0.95), 7.0);
        assert!(percentile(&[], 0.5).is_nan());
    }

    #[test]
    fn median_of_rounds() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&[10.0]), 10.0);
    }

    #[test]
    fn summary_counts_only_successes_in_latency() {
        let outcomes = vec![
            Outcome {
                latencies_ms: vec![10.0, 20.0],
                errors: 1,
                busy: 2,
            },
            Outcome {
                latencies_ms: vec![30.0, 40.0],
                errors: 0,
                busy: 0,
            },
        ];
        let stats = summarize(outcomes, Duration::from_secs(2));
        assert_eq!((stats.ok, stats.errors, stats.busy), (4, 1, 2));
        assert_eq!(stats.throughput, 2.0);
        assert_eq!(stats.mean_ms, 25.0);
        assert_eq!(stats.p50_ms, 20.0);
    }
}
