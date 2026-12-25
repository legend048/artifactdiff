use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use artifactdiff_core::{
    default_cache_dir, BudgetConfig, CompareOptions, ComparisonEngine, ComparisonStatus,
    PersistentCacheConfig, DEFAULT_PERSISTENT_CACHE_MAX_BYTES, GIB, KIB, MIB,
};
use artifactdiff_formats::default_registry;
use artifactdiff_report::{
    escape_terminal_str, render_html, render_json, render_terminal_with_options, TerminalOptions,
};
use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "artifactdiff",
    version,
    about = "Compare software artifacts with streaming I/O, bounded resources, and structured output."
)]
struct Cli {
    /// Left artifact path.
    left: PathBuf,
    /// Right artifact path.
    right: PathBuf,
    /// Write JSON report to the given path (use '-' for stdout).
    #[arg(long, value_name = "PATH")]
    json: Option<PathBuf>,
    /// Write a self-contained, script-free HTML report to the given path.
    #[arg(long, value_name = "PATH")]
    html: Option<PathBuf>,
    /// Enable the persistent versioned local disk cache.
    #[arg(long)]
    cache: bool,
    /// Disable the persistent disk cache (overrides --cache and --cache-dir).
    #[arg(long)]
    no_cache: bool,
    /// Directory for the persistent disk cache (implies --cache unless --no-cache).
    #[arg(long, value_name = "PATH")]
    cache_dir: Option<PathBuf>,
    /// Maximum persistent cache size (binary units: B, KiB, MiB, GiB, TiB).
    #[arg(long, value_name = "SIZE", value_parser = parse_binary_size)]
    cache_max_size: Option<u64>,
    /// Disable format-specific parsing and compare raw bytes only.
    #[arg(long)]
    shallow: bool,
    /// Exclude matching relative paths or member names (repeatable glob: *.log, build/**).
    #[arg(long = "exclude", value_name = "GLOB")]
    exclude: Vec<String>,
    /// Ignore archive metadata differences (mtime, mode, uid/gid, member order).
    #[arg(long)]
    ignore_metadata: bool,
    /// Always print raw hex/ASCII byte previews in terminal output even when text or structural diffs exist.
    #[arg(long)]
    raw_previews: bool,
    /// Number of worker threads for parallel comparison (default: available parallelism).
    #[arg(long, value_name = "N", value_parser = parse_positive_threads)]
    threads: Option<usize>,
    /// Maximum managed in-flight memory budget (binary units: B, KiB, MiB, GiB, TiB).
    #[arg(long, value_name = "SIZE", value_parser = parse_binary_size)]
    memory_limit: Option<u64>,
    /// Maximum live temporary storage budget (binary units: B, KiB, MiB, GiB, TiB).
    #[arg(long, value_name = "SIZE", value_parser = parse_binary_size)]
    max_temp_size: Option<u64>,
    /// Cumulative maximum expanded/decompressed bytes (binary units: B, KiB, MiB, GiB, TiB).
    #[arg(long, value_name = "SIZE", value_parser = parse_binary_size)]
    max_expanded_size: Option<u64>,
    /// Maximum recursion depth (root depth is 0).
    #[arg(long, value_name = "DEPTH")]
    max_depth: Option<u32>,
    /// Maximum entries processed.
    #[arg(long, value_name = "COUNT")]
    max_entries: Option<u64>,
    /// Maximum report size budget (binary units: B, KiB, MiB, GiB, TiB).
    #[arg(long, value_name = "SIZE", value_parser = parse_binary_size)]
    max_report_size: Option<u64>,
    /// Cooperative timeout in seconds.
    #[arg(long, value_name = "SECONDS")]
    timeout: Option<u64>,
    /// Include execution statistics in the report.
    #[arg(long)]
    stats: bool,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            // Print help/version normally; map usage errors to exit code 2.
            let is_help_or_version = err.exit_code() == 0;
            let _ = err.print();
            return if is_help_or_version {
                ExitCode::from(0)
            } else {
                ExitCode::from(2)
            };
        }
    };

    match run(cli) {
        Ok(status) => status_exit_code(status),
        Err(err) => {
            let _ = writeln!(io::stderr(), "error: {err:#}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: Cli) -> Result<ComparisonStatus> {
    let mut budget = BudgetConfig::default();
    if let Some(v) = cli.memory_limit {
        budget.max_memory_bytes = v;
    }
    if let Some(v) = cli.max_temp_size {
        budget.max_temp_bytes = v;
    }
    if let Some(v) = cli.max_expanded_size {
        budget.max_expanded_bytes = v;
    }
    if let Some(v) = cli.max_depth {
        budget.max_depth = v;
    }
    if let Some(v) = cli.max_entries {
        budget.max_entries = v;
    }
    if let Some(v) = cli.max_report_size {
        budget.max_report_bytes = v;
    }
    if let Some(secs) = cli.timeout {
        budget.timeout = Some(Duration::from_secs(secs));
    }

    let persistent_cache = if cli.no_cache {
        None
    } else if cli.cache || cli.cache_dir.is_some() {
        Some(PersistentCacheConfig {
            dir: cli.cache_dir.unwrap_or_else(default_cache_dir),
            max_bytes: cli
                .cache_max_size
                .unwrap_or(DEFAULT_PERSISTENT_CACHE_MAX_BYTES),
        })
    } else {
        None
    };

    let mut options = CompareOptions {
        shallow: cli.shallow,
        budget,
        include_stats: cli.stats,
        persistent_cache,
        exclude_globs: cli.exclude,
        ignore_metadata: cli.ignore_metadata,
        ..CompareOptions::default()
    };
    if let Some(threads) = cli.threads {
        options.threads = threads;
    }

    let engine = ComparisonEngine::new(Arc::new(default_registry()));
    let report = engine.compare_paths(&cli.left, &cli.right, options)?;

    if let Some(html_path) = &cli.html {
        let html_output = render_html(&report);
        fs::write(html_path, html_output)
            .with_context(|| format!("failed to write HTML report to {}", html_path.display()))?;
    }

    if let Some(json_path) = &cli.json {
        let json_output = render_json(&report, true).context("failed to serialize JSON report")?;
        if json_path.as_os_str() == "-" {
            let mut stdout = io::stdout().lock();
            stdout
                .write_all(json_output.as_bytes())
                .context("failed to write JSON report to stdout")?;
            stdout
                .write_all(b"\n")
                .context("failed to write trailing newline to stdout")?;

            let mut stderr = io::stderr().lock();
            for diag in &report.diagnostics {
                let _ = writeln!(
                    stderr,
                    "diagnostic [{}]: {}",
                    escape_terminal_str(&diag.code),
                    escape_terminal_str(&diag.message)
                );
            }
        } else {
            fs::write(json_path, format!("{json_output}\n")).with_context(|| {
                format!("failed to write JSON report to {}", json_path.display())
            })?;
            let terminal = render_terminal_with_options(
                &report,
                TerminalOptions {
                    raw_previews: cli.raw_previews,
                },
            );
            let mut stdout = io::stdout().lock();
            stdout
                .write_all(terminal.as_bytes())
                .context("failed to write terminal report")?;
        }
    } else {
        let terminal = render_terminal_with_options(
            &report,
            TerminalOptions {
                raw_previews: cli.raw_previews,
            },
        );
        let mut stdout = io::stdout().lock();
        stdout
            .write_all(terminal.as_bytes())
            .context("failed to write terminal report")?;
    }

    Ok(report.status)
}

fn status_exit_code(status: ComparisonStatus) -> ExitCode {
    match status {
        ComparisonStatus::Identical => ExitCode::from(0),
        ComparisonStatus::Different => ExitCode::from(1),
        ComparisonStatus::Incomplete => ExitCode::from(3),
    }
}

fn parse_positive_threads(raw: &str) -> Result<usize> {
    let n: usize = raw
        .trim()
        .parse()
        .with_context(|| format!("invalid thread count '{raw}'"))?;
    if n == 0 {
        bail!("--threads must be at least 1");
    }
    Ok(n)
}

/// Parse an explicit binary-unit byte size (`B`, `KiB`, `MiB`, `GiB`, `TiB`).
fn parse_binary_size(raw: &str) -> Result<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("size cannot be empty");
    }

    let split_idx = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (num_str, unit_str) = trimmed.split_at(split_idx);
    if num_str.is_empty() {
        bail!("invalid size '{raw}': missing integer value");
    }

    let value: u64 = num_str
        .parse()
        .with_context(|| format!("invalid size integer '{num_str}'"))?;
    let unit = unit_str.trim();
    let multiplier = match unit {
        "" | "B" => 1u64,
        "KiB" => KIB,
        "MiB" => MIB,
        "GiB" => GIB,
        "TiB" => GIB.checked_mul(1024).context("TiB multiplier overflow")?,
        other => bail!(
            "unsupported size unit '{other}'; use explicit binary units: B, KiB, MiB, GiB, TiB"
        ),
    };

    value
        .checked_mul(multiplier)
        .with_context(|| format!("size '{raw}' overflows u64"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_explicit_binary_units() {
        assert_eq!(parse_binary_size("0B").unwrap(), 0);
        assert_eq!(parse_binary_size("64").unwrap(), 64);
        assert_eq!(parse_binary_size("1KiB").unwrap(), 1024);
        assert_eq!(parse_binary_size("256MiB").unwrap(), 256 * MIB);
        assert_eq!(parse_binary_size("2GiB").unwrap(), 2 * GIB);
        assert!(parse_binary_size("1MB").is_err());
        assert!(parse_binary_size("KiB").is_err());
        assert!(parse_binary_size("99999999TiB").is_err());
    }
}
