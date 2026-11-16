//! `a4aa-dialects` — the multi-agent dialect registry's command-line probe.
//!
//! Two read-only commands:
//!
//! - `list` prints every published adapter card, its primary/alternate
//!   lanes, the command/flag tokens its launch chain relies on, and its
//!   `last_verified` date.
//! - `probe` checks the freshness window offline, and with
//!   `--check-binaries` also probes each installed binary's `--version` and
//!   `--help` for the declared surface. A missing token is reported as
//!   drift; `--gate` turns any stale or drifting row into a non-zero exit.
//!
//! The probe never launches an agent session, never reads credentials and
//! never touches the network: only `--version`/`--help` on a resolved
//! executable.

use std::path::PathBuf;

use a4aa_dialects::freshness::{
    freshness_rows, probe_binary, BinaryProbe, Date, Freshness, FreshnessRow, DEFAULT_WINDOW_DAYS,
};
use serde_json::{json, Value};

const USAGE: &str = "usage: a4aa-dialects <command>

commands:
  list  [--json] [--dialect <name>] [--window-days <days>] [--today <YYYY-MM-DD>]
        one row per published agent dialect: binary, lanes, last_verified,
        freshness and the command/flag tokens its card launch chain declares.
  probe [--json] [--offline] [--check-binaries] [--bin-dir <dir>] [--gate]
        [--dialect <name>] [--window-days <days>] [--today <YYYY-MM-DD>]
        offline freshness check; --check-binaries adds local --version/--help
        drift detection. --gate exits non-zero for any stale/invalid/future
        date, missing binary or missing declared token.
  --version | --help

The default freshness window is 14 days. `--today` pins the reference day so
a probe is reproducible; the default is today in UTC.";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&args));
}

fn run(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("list") => list(&args[1..]),
        Some("probe") => probe(&args[1..]),
        Some("--version" | "-V" | "version") => {
            println!("a4aa-dialects {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Some("--help" | "-h" | "help") => {
            println!("{USAGE}");
            0
        }
        Some(other) => {
            eprintln!("a4aa-dialects: unknown command {other:?}\n\n{USAGE}");
            2
        }
        None => {
            eprintln!("{USAGE}");
            2
        }
    }
}

#[derive(Default)]
struct Options {
    json: bool,
    check_binaries: bool,
    gate: bool,
    dialect: Option<String>,
    window_days: Option<i64>,
    today: Option<Date>,
    bin_dir: Option<PathBuf>,
}

fn parse_options(args: &[String], allow_probe_flags: bool) -> Result<Options, String> {
    let mut options = Options::default();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--json" => options.json = true,
            "--check-binaries" if allow_probe_flags => options.check_binaries = true,
            "--offline" if allow_probe_flags => {}
            "--gate" if allow_probe_flags => options.gate = true,
            "--dialect" => {
                options.dialect = Some(
                    rest.next()
                        .ok_or_else(|| "missing --dialect value".to_string())?
                        .clone(),
                );
            }
            "--window-days" => {
                let value = rest
                    .next()
                    .ok_or_else(|| "missing --window-days value".to_string())?;
                let days = value.parse::<i64>().map_err(|_| {
                    format!("--window-days expects a non-negative integer, got {value:?}")
                })?;
                if days < 0 {
                    return Err("--window-days expects a non-negative integer".to_string());
                }
                options.window_days = Some(days);
            }
            "--today" => {
                let value = rest
                    .next()
                    .ok_or_else(|| "missing --today value".to_string())?;
                options.today = Some(
                    Date::parse(value)
                        .ok_or_else(|| format!("--today expects YYYY-MM-DD, got {value:?}"))?,
                );
            }
            "--bin-dir" if allow_probe_flags => {
                options.bin_dir = Some(PathBuf::from(
                    rest.next()
                        .ok_or_else(|| "missing --bin-dir value".to_string())?,
                ));
            }
            other => return Err(format!("unknown flag {other:?}")),
        }
    }
    Ok(options)
}

fn selected_rows(options: &Options) -> Result<(Vec<FreshnessRow>, i64, Date), String> {
    let today = match options.today {
        Some(today) => today,
        None => {
            Date::today_utc().ok_or_else(|| "system clock is before the Unix epoch".to_string())?
        }
    };
    let window = options.window_days.unwrap_or(DEFAULT_WINDOW_DAYS);
    let mut rows = freshness_rows(today, window);
    if let Some(name) = options.dialect.as_deref() {
        rows.retain(|row| row.name == name);
        if rows.is_empty() {
            let known: Vec<_> = freshness_rows(today, window)
                .iter()
                .map(|row| row.name)
                .collect();
            return Err(format!(
                "unknown dialect {name:?}; known: {}",
                known.join(", ")
            ));
        }
    }
    Ok((rows, window, today))
}

fn list(args: &[String]) -> i32 {
    let options = match parse_options(args, false) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("a4aa-dialects list: {error}");
            return 2;
        }
    };
    let (rows, window, today) = match selected_rows(&options) {
        Ok(selected) => selected,
        Err(error) => {
            eprintln!("a4aa-dialects list: {error}");
            return 2;
        }
    };
    if options.json {
        let values: Vec<Value> = rows.iter().map(row_json).collect();
        print_json(&json!({
            "today": date_text(today),
            "windowDays": window,
            "dialects": values,
        }));
    } else {
        println!(
            "{} published dialect(s); freshness window {window} day(s), reference day {}",
            rows.len(),
            date_text(today)
        );
        println!(
            "{:<14} {:<14} {:<13} {:>4}  {:<7} {:<8} alternates",
            "name", "binary", "last_verified", "age", "state", "primary"
        );
        for row in &rows {
            let age = row
                .age_days
                .map(|days| days.to_string())
                .unwrap_or_else(|| "-".to_string());
            println!(
                "{:<14} {:<14} {:<13} {:>4}  {:<7} {:<8} {}",
                row.name,
                row.binary,
                row.last_verified,
                age,
                row.state.as_str(),
                row.primary_lane,
                if row.alternate_lanes.is_empty() {
                    "-".to_string()
                } else {
                    row.alternate_lanes.join(",")
                }
            );
        }
    }
    0
}

fn probe(args: &[String]) -> i32 {
    let options = match parse_options(args, true) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("a4aa-dialects probe: {error}");
            return 2;
        }
    };
    let (rows, window, today) = match selected_rows(&options) {
        Ok(selected) => selected,
        Err(error) => {
            eprintln!("a4aa-dialects probe: {error}");
            return 2;
        }
    };

    let probes: Vec<Option<BinaryProbe>> = rows
        .iter()
        .map(|row| {
            options
                .check_binaries
                .then(|| probe_binary(row, options.bin_dir.as_deref()))
        })
        .collect();

    let stale = rows
        .iter()
        .filter(|row| row.state != Freshness::Fresh)
        .count();
    let binary_issues = probes
        .iter()
        .flatten()
        .filter(|probe| !probe.clean())
        .count();

    if options.json {
        let values: Vec<Value> = rows
            .iter()
            .zip(&probes)
            .map(|(row, probe)| row_json_with_probe(row, probe.as_ref()))
            .collect();
        print_json(&json!({
            "today": date_text(today),
            "windowDays": window,
            "checkBinaries": options.check_binaries,
            "stale": stale,
            "binaryIssues": binary_issues,
            "dialects": values,
        }));
    } else {
        println!(
            "freshness: {} checked, {} issue(s); window {window} day(s), reference day {}",
            rows.len(),
            stale,
            date_text(today)
        );
        for row in &rows {
            if row.state == Freshness::Fresh {
                continue;
            }
            let age = row
                .age_days
                .map(|days| format!("{days}d"))
                .unwrap_or_else(|| "-".to_string());
            println!(
                "  {:<14} {} last_verified {} ({age})",
                row.name,
                row.state.as_str(),
                row.last_verified
            );
        }
        if options.check_binaries {
            println!(
                "local binaries: {} probed, {binary_issues} issue(s)",
                probes.iter().flatten().count()
            );
            for (row, probe) in rows.iter().zip(&probes) {
                let Some(probe) = probe else { continue };
                if probe.clean() {
                    continue;
                }
                if let Some(error) = &probe.error {
                    println!("  {:<14} {error}", row.name);
                } else {
                    println!(
                        "  {:<14} drift: missing {}",
                        row.name,
                        probe.missing_tokens.join(", ")
                    );
                }
            }
        }
    }

    if options.gate && (stale > 0 || binary_issues > 0) {
        1
    } else {
        0
    }
}

fn print_json(value: &Value) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => println!("{text}"),
        Err(error) => eprintln!("a4aa-dialects: cannot serialize report: {error}"),
    }
}

fn date_text(date: Date) -> String {
    format!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
}

fn row_json(row: &FreshnessRow) -> Value {
    json!({
        "name": row.name,
        "label": row.label,
        "binary": row.binary,
        "lastVerified": row.last_verified,
        "ageDays": row.age_days,
        "freshness": row.state.as_str(),
        "primaryLane": row.primary_lane,
        "alternateLanes": row.alternate_lanes,
        "expectedTokens": row.expected_tokens,
    })
}

fn row_json_with_probe(row: &FreshnessRow, probe: Option<&BinaryProbe>) -> Value {
    let mut value = row_json(row);
    if let Some(probe) = probe {
        value["binaryProbe"] = json!({
            "path": probe.path.as_ref().map(|path| path.display().to_string()),
            "version": probe.version,
            "versionFlag": probe.version_flag,
            "helpFlag": probe.help_flag,
            "missingTokens": probe.missing_tokens,
            "error": probe.error,
            "clean": probe.clean(),
        });
    }
    value
}
