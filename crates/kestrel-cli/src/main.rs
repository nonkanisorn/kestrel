use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use kestrel_core::{DownloadRequest, EngineConfig, KestrelEngine, SsrfPolicy};

#[derive(Debug, Parser)]
#[command(
    name = "kestrel",
    version,
    about = "Kestrel high-speed download manager CLI"
)]
struct Cli {
    /// Directory where downloaded files are saved.
    #[arg(long, default_value = "./downloads")]
    dir: PathBuf,

    /// Directory where SQLite state and quarantine files are stored.
    #[arg(long, default_value = "./.kestrel-data")]
    data_dir: PathBuf,

    /// Enable ClamAV scanning via PATH (clamdscan / clamscan).
    #[arg(long, default_value_t = false)]
    clamav: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Download a file using multi-connection segmented HTTP + work stealing.
    Download {
        /// Source HTTP/HTTPS URL.
        url: String,
        /// Override output filename.
        #[arg(short, long)]
        output: Option<String>,
        /// Number of parallel connections (1..=32).
        #[arg(short, long, default_value_t = 16)]
        connections: usize,
        /// Global speed limit in bytes/sec (0 = unlimited).
        #[arg(long, default_value_t = 0)]
        limit_bps: u64,
        /// Expected checksum (sha256:<hex> or md5:<hex>).
        #[arg(long)]
        checksum: Option<String>,
        /// Custom HTTP header in `Name: Value` format (repeatable).
        #[arg(short = 'H', long = "header")]
        headers: Vec<String>,
    },
    /// Resume a paused or failed download by task ID.
    Resume { id: String },
    /// Replace an expired URL on a NeedsUrlRefresh task and resume it.
    RefreshUrl { id: String, new_url: String },
    /// Inspect an .m3u8 playlist or YouTube/social URL via yt-dlp.
    Inspect {
        url: String,
        #[arg(short = 'H', long = "header")]
        headers: Vec<String>,
    },
    /// Download and mux an HLS (.m3u8) stream concurrently.
    Hls {
        url: String,
        #[arg(short, long)]
        output: Option<String>,
        #[arg(short, long, default_value_t = 16)]
        connections: usize,
        #[arg(long)]
        variant: Option<usize>,
        #[arg(short = 'H', long = "header")]
        headers: Vec<String>,
    },
    /// Download a YouTube/social video (up to 4K) or audio-only stream via yt-dlp + ffmpeg.
    Media {
        url: String,
        #[arg(short, long)]
        output: Option<String>,
        #[arg(long, default_value_t = false)]
        audio_only: bool,
        #[arg(short = 'H', long = "header")]
        headers: Vec<String>,
    },
    /// List all persisted download tasks.
    List,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let cli = Cli::parse();
    let mut cfg = EngineConfig::with_dirs(cli.dir, cli.data_dir);
    cfg.scan.use_clamav = cli.clamav;

    let engine = KestrelEngine::new(cfg)
        .await
        .context("failed to initialize KestrelEngine")?;

    match cli.command {
        Commands::Download {
            url,
            output,
            connections,
            limit_bps,
            checksum,
            headers,
        } => {
            if limit_bps > 0 {
                engine.set_speed_limit(limit_bps).await;
            }
            let parsed_headers = parse_headers(&headers)?;
            let mut rx = engine.subscribe_events();

            let reporter = tokio::spawn(async move {
                while let Ok(ev) = rx.recv().await {
                    let pct = ev
                        .total_bytes
                        .filter(|&t| t > 0)
                        .map(|t| (ev.downloaded_bytes as f64 / t as f64) * 100.0)
                        .unwrap_or(0.0);
                    eprintln!(
                        "[{}] {:?} {:.1}% ({} bytes) @ {} KB/s",
                        ev.id,
                        ev.status,
                        pct,
                        ev.downloaded_bytes,
                        ev.speed_bps / 1024
                    );
                }
            });

            let record = engine
                .download(DownloadRequest {
                    url,
                    filename_override: output,
                    headers: parsed_headers,
                    expected_checksum: checksum,
                    connections: Some(connections),
                    ssrf_policy: SsrfPolicy::AllowLocalNetwork,
                })
                .await
                .context("download failed")?;

            reporter.abort();
            println!(
                "Completed: id={} path={} status={:?} scan={:?}",
                record.id, record.final_path, record.status, record.scan_status
            );
        }
        Commands::Resume { id } => {
            let record = engine.resume(&id).await.context("resume failed")?;
            println!(
                "Resumed: id={} path={} status={:?}",
                record.id, record.final_path, record.status
            );
        }
        Commands::RefreshUrl { id, new_url } => {
            let record = engine
                .refresh_url(&id, new_url)
                .await
                .context("refresh-url failed")?;
            println!(
                "Refreshed & Resumed: id={} path={} status={:?}",
                record.id, record.final_path, record.status
            );
        }
        Commands::Inspect { url, headers } => {
            let parsed_headers = parse_headers(&headers)?;
            if url.contains(".m3u8") {
                let info = engine
                    .inspect_hls(&url, &parsed_headers, SsrfPolicy::AllowLocalNetwork)
                    .await
                    .context("HLS inspection failed")?;
                println!("{info:#?}");
            } else {
                let info = engine
                    .inspect_media(&url, &parsed_headers)
                    .await
                    .context("yt-dlp inspection failed")?;
                println!("Title: {}", info.title);
                for f in &info.formats {
                    println!(
                        "  [{}] {} | {:?} | vcodec={:?} acodec={:?}",
                        f.format_id, f.ext, f.resolution, f.vcodec, f.acodec
                    );
                }
            }
        }
        Commands::Hls {
            url,
            output,
            connections,
            variant,
            headers,
        } => {
            let parsed_headers = parse_headers(&headers)?;
            let out = engine
                .download_hls(
                    url,
                    output,
                    parsed_headers,
                    Some(connections),
                    variant,
                    SsrfPolicy::AllowLocalNetwork,
                )
                .await
                .context("HLS download failed")?;
            println!("HLS Completed: {}", out.display());
        }
        Commands::Media {
            url,
            output,
            audio_only,
            headers,
        } => {
            let parsed_headers = parse_headers(&headers)?;
            let out = engine
                .download_media(&url, output, parsed_headers, audio_only)
                .await
                .context("media download failed")?;
            println!("Media Completed: {}", out.display());
        }
        Commands::List => {
            let list = engine
                .list_downloads()
                .await
                .context("failed to list downloads")?;
            for rec in list {
                println!(
                    "{} | {:?} | {} | {}/{:?} bytes | {}",
                    rec.id,
                    rec.status,
                    rec.filename,
                    rec.downloaded_bytes,
                    rec.total_bytes,
                    rec.category
                );
            }
        }
    }

    Ok(())
}

fn parse_headers(raw: &[String]) -> Result<HashMap<String, String>> {
    let mut map = HashMap::new();
    for item in raw {
        let (k, v) = item
            .split_once(':')
            .with_context(|| format!("invalid header '{item}'; expected 'Name: Value'"))?;
        map.insert(k.trim().to_string(), v.trim().to_string());
    }
    Ok(map)
}
