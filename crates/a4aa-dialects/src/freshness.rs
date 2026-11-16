//! Freshness and CLI-surface probes for the published dialects.
//!
//! `last_verified` is a release gate, not a per-commit lint. This module
//! turns every published card into one probe row and answers two questions
//! without contacting an agent:
//!
//! - **Offline freshness** — is the recorded date a real calendar day, how
//!   old is it against a supplied reference day, and does it fall inside the
//!   freshness window? No installed binary or network is needed.
//! - **Local CLI drift** — when a local binary is available, which of the
//!   card's declared command/flag tokens are absent from its `--help` output?
//!   The check is deliberately advisory: upstream help output may hide a
//!   supported flag, so a missing token is reported as drift for review, not
//!   silently treated as proof that the card is wrong.
//!
//! Both answers are derived from the cards themselves. No second table of
//! expected arguments is maintained here, so a card edit cannot leave the
//! probe describing a surface the adapter no longer uses.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use a4aa::card::{AgentCard, AgentSurface, CliSurface};

use crate::{cards, native};

/// Release-tooling freshness window, in days, when the caller names none.
pub const DEFAULT_WINDOW_DAYS: i64 = 14;

/// One calendar day in UTC. Kept explicit so a probe can be replayed against
/// a fixed day instead of the machine clock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Date {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl Date {
    /// Parse a strict `YYYY-MM-DD` calendar date. Unlike a shape-only check,
    /// this rejects days that do not exist in the named month.
    pub fn parse(text: &str) -> Option<Date> {
        let bytes = text.as_bytes();
        if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
            return None;
        }
        if !bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
        {
            return None;
        }
        let year = text[..4].parse::<i32>().ok()?;
        let month = text[5..7].parse::<u32>().ok()?;
        let day = text[8..10].parse::<u32>().ok()?;
        if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
            return None;
        }
        Some(Date { year, month, day })
    }

    /// Today's UTC calendar day. `None` only when the clock is before the
    /// Unix epoch (there is no meaningful negative-day answer here).
    pub fn today_utc() -> Option<Date> {
        let seconds = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let days = i64::try_from(seconds / 86_400).ok()?;
        Date::from_days(days)
    }

    /// Days since 1970-01-01 (Howard Hinnant's civil-date algorithm).
    pub fn to_days(self) -> i64 {
        let mut year = i64::from(self.year);
        let month = i64::from(self.month);
        let day = i64::from(self.day);
        if month <= 2 {
            year -= 1;
        }
        let era = if year >= 0 { year } else { year - 399 } / 400;
        let year_of_era = year - era * 400;
        let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        era * 146_097 + day_of_era - 719_468
    }

    /// Inverse of [`Date::to_days`].
    pub fn from_days(days: i64) -> Option<Date> {
        let days = days.checked_add(719_468)?;
        let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
        let day_of_era = days - era * 146_097;
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let mut year = year_of_era + era * 400;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_prime = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
        let month = month_prime + if month_prime < 10 { 3 } else { -9 };
        if month <= 2 {
            year += 1;
        }
        let date = Date {
            year: i32::try_from(year).ok()?,
            month: u32::try_from(month).ok()?,
            day: u32::try_from(day).ok()?,
        };
        (date.year >= -9999 && date.year <= 9999).then_some(date)
    }
}

fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// How a `last_verified` date relates to a reference day and window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Freshness {
    /// Inside the window, including the boundary day.
    Fresh,
    /// Older than the window.
    Stale,
    /// After the reference day — a typo or a future pin, never silently
    /// counted as fresh.
    Future,
    /// Not a `YYYY-MM-DD` calendar date.
    Invalid,
}

impl Freshness {
    pub fn as_str(self) -> &'static str {
        match self {
            Freshness::Fresh => "fresh",
            Freshness::Stale => "stale",
            Freshness::Future => "future",
            Freshness::Invalid => "invalid",
        }
    }
}

/// One dialect's offline freshness row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FreshnessRow {
    pub name: &'static str,
    pub label: &'static str,
    pub binary: &'static str,
    pub last_verified: &'static str,
    /// Reference day minus `last_verified`, in days. `None` for an invalid
    /// date or an unrepresentable clock.
    pub age_days: Option<i64>,
    pub state: Freshness,
    pub primary_lane: &'static str,
    pub alternate_lanes: Vec<&'static str>,
    /// Command/flag tokens the card's launch chain relies on.
    pub expected_tokens: Vec<&'static str>,
    /// `--help`/`-h` invocations (including subcommand chains) whose
    /// combined output is searched for `expected_tokens`.
    pub help_invocations: Vec<Vec<&'static str>>,
}

/// Freshness for one date against one reference day and window.
pub fn freshness_of(
    last_verified: &str,
    today: Date,
    window_days: i64,
) -> (Freshness, Option<i64>) {
    let Some(verified) = Date::parse(last_verified) else {
        return (Freshness::Invalid, None);
    };
    let age = today.to_days() - verified.to_days();
    if age < 0 {
        (Freshness::Future, Some(age))
    } else if age > window_days.max(0) {
        (Freshness::Stale, Some(age))
    } else {
        (Freshness::Fresh, Some(age))
    }
}

/// Build the offline probe rows for every published adapter card.
pub fn freshness_rows(today: Date, window_days: i64) -> Vec<FreshnessRow> {
    cards()
        .map(|(name, card)| {
            let (state, age_days) = freshness_of(native_last_verified(name), today, window_days);
            FreshnessRow {
                name,
                label: card.label,
                binary: card.detect.binaries.first().copied().unwrap_or(""),
                last_verified: native_last_verified(name),
                age_days,
                state,
                primary_lane: lane_name(&card.surface),
                alternate_lanes: card
                    .alternates
                    .iter()
                    .map(|a| lane_name(&a.surface))
                    .collect(),
                expected_tokens: expected_tokens(card),
                help_invocations: help_invocations(card),
            }
        })
        .collect()
}

/// The native table's `last_verified` for `name`, or `""` when the registry
/// and cards disagree (a state the aggregate tests already forbid).
fn native_last_verified(name: &str) -> &'static str {
    native(name).map(|table| table.last_verified).unwrap_or("")
}

fn lane_name(surface: &AgentSurface) -> &'static str {
    match surface {
        AgentSurface::Acp { .. } => "acp",
        AgentSurface::Cli(_) => "cli",
        AgentSurface::Rpc(_) => "rpc",
        AgentSurface::Serve { .. } => "serve",
    }
}

/// Every command/flag token the card's primary and alternate launches rely
/// on, deduplicated and sorted.
///
/// Only positionals before the first flag are kept from a spawn chain, and
/// only dash-prefixed tokens are kept from argument templates. Values such as
/// `sdk`, `rpc`, `0` or `{sessionId}` are configuration, not stable CLI
/// surface, so they are not drift-tested.
pub fn expected_tokens(card: &'static AgentCard) -> Vec<&'static str> {
    let mut tokens = Vec::new();
    collect_surface_tokens(&card.surface, &mut tokens);
    for alternate in card.alternates {
        collect_surface_tokens(&alternate.surface, &mut tokens);
    }
    tokens.sort_unstable();
    tokens.dedup();
    tokens
}

/// The help commands worth running for one card: the top level plus each
/// leading subcommand chain. `codex app-server --stdio` lives in the
/// `app-server` subcommand's help, not the top-level banner, and the same is
/// true for `opencode serve`, `droid exec` and `grok agent stdio`.
pub fn help_invocations(card: &'static AgentCard) -> Vec<Vec<&'static str>> {
    let mut invocations = vec![vec!["--help"], vec!["-h"]];
    let mut add_chain = |chain: Vec<&'static str>| {
        if chain.is_empty() {
            return;
        }
        for flag in ["--help", "-h"] {
            let mut invocation = chain.clone();
            invocation.push(flag);
            invocations.push(invocation);
        }
    };
    add_chain(leading_positionals(surface_spawn_args(&card.surface)));
    for alternate in card.alternates {
        add_chain(leading_positionals(surface_spawn_args(&alternate.surface)));
    }
    if let AgentSurface::Cli(cli) = &card.surface {
        add_chain(leading_positionals(cli.resume_spawn_args));
        add_chain(leading_positionals(cli.open_args));
    }
    for alternate in card.alternates {
        if let AgentSurface::Cli(cli) = &alternate.surface {
            add_chain(leading_positionals(cli.resume_spawn_args));
            add_chain(leading_positionals(cli.open_args));
        }
    }
    invocations.sort_unstable();
    invocations.dedup();
    invocations
}

fn surface_spawn_args(surface: &'static AgentSurface) -> &'static [&'static str] {
    match surface {
        AgentSurface::Acp { spawn_args, .. } | AgentSurface::Serve { spawn_args } => spawn_args,
        AgentSurface::Rpc(rpc) => rpc.spawn_args,
        AgentSurface::Cli(cli) => cli.spawn_args,
    }
}

fn leading_positionals(args: &'static [&'static str]) -> Vec<&'static str> {
    args.iter()
        .take_while(|token| !token.starts_with('-') && !is_placeholder(token))
        .copied()
        .collect()
}

fn collect_surface_tokens(surface: &'static AgentSurface, tokens: &mut Vec<&'static str>) {
    match surface {
        AgentSurface::Acp { spawn_args, .. } | AgentSurface::Serve { spawn_args } => {
            collect_spawn_tokens(spawn_args, tokens)
        }
        AgentSurface::Rpc(rpc) => collect_spawn_tokens(rpc.spawn_args, tokens),
        AgentSurface::Cli(cli) => collect_cli_tokens(cli, tokens),
    }
}

fn collect_spawn_tokens(args: &'static [&'static str], tokens: &mut Vec<&'static str>) {
    for (index, token) in args.iter().enumerate() {
        if is_placeholder(token) {
            continue;
        }
        if token.starts_with('-') {
            tokens.push(token);
        } else if index == 0 || !args[..index].iter().any(|arg| arg.starts_with('-')) {
            // A leading run of positionals is the subcommand chain
            // (`agent stdio`, `app-server`); once a flag appears, a
            // positional is that flag's value.
            tokens.push(token);
        }
    }
}

fn collect_cli_tokens(cli: &'static CliSurface, tokens: &mut Vec<&'static str>) {
    // Spawn chains carry subcommands (`exec resume`, `create-chat`) as well
    // as flags; argument templates only contribute flags, because every
    // positional there is a value or a prompt.
    collect_spawn_tokens(cli.spawn_args, tokens);
    collect_spawn_tokens(cli.resume_spawn_args, tokens);
    collect_spawn_tokens(cli.open_args, tokens);
    for args in [cli.args, cli.trusted_workspace_args, cli.resume_args] {
        for token in args {
            if !is_placeholder(token) && token.starts_with('-') {
                tokens.push(token);
            }
        }
    }
}

fn is_placeholder(token: &str) -> bool {
    token.is_empty() || token.contains('{') || token.contains('}')
}

/// One local binary probe for a dialect row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BinaryProbe {
    /// Resolved executable path, if one was found.
    pub path: Option<PathBuf>,
    /// First line of the version banner, when the binary answered a version
    /// flag.
    pub version: Option<String>,
    /// The flag that produced `version`.
    pub version_flag: Option<&'static str>,
    /// The help flag that produced usable text.
    pub help_flag: Option<&'static str>,
    /// Declared tokens absent from the help text, sorted by card order.
    pub missing_tokens: Vec<&'static str>,
    /// Why the binary could not be probed, when it could not.
    pub error: Option<String>,
}

impl BinaryProbe {
    /// `true` when the binary was found and every declared token appeared.
    pub fn clean(&self) -> bool {
        self.error.is_none() && self.missing_tokens.is_empty()
    }
}

/// Probe one row's installed binary. `bin_dir` overrides `PATH`; it is the
/// deterministic seam tests and release checkouts use.
pub fn probe_binary(row: &FreshnessRow, bin_dir: Option<&Path>) -> BinaryProbe {
    let Some(path) = resolve_binary(row.binary, bin_dir) else {
        return BinaryProbe {
            path: None,
            version: None,
            version_flag: None,
            help_flag: None,
            missing_tokens: Vec::new(),
            error: Some(match bin_dir {
                Some(dir) => format!("{} not found in {}", row.binary, dir.display()),
                None => format!("{} not found on PATH", row.binary),
            }),
        };
    };

    let mut version = None;
    let mut version_flag = None;
    for flag in ["--version", "-v", "version"] {
        match run_capture(&path, &[flag]) {
            Ok(output) if output.status_success && looks_like_version(&output.combined) => {
                version = Some(first_line(&output.stdout, &output.stderr));
                version_flag = Some(flag);
                break;
            }
            _ => continue,
        }
    }

    let mut help_text = String::new();
    let mut help_flag = None;
    let mut help_error = None;
    for invocation in &row.help_invocations {
        let Ok(output) = run_capture(&path, invocation) else {
            continue;
        };
        if output.combined.trim().is_empty() {
            continue;
        }
        // A failed command can still print usage; a crashed or permission-
        // denied binary can print a stack trace. Only the former is help
        // text, so a probe failure stays an error instead of becoming a
        // false drift finding.
        let looks_like_help =
            output.status_success || output.combined.to_ascii_lowercase().contains("usage");
        if !looks_like_help {
            help_error.get_or_insert_with(|| first_line(&output.stdout, &output.stderr));
            continue;
        }
        help_flag.get_or_insert_with(|| invocation.last().copied().unwrap_or("--help"));
        if !help_text.is_empty() {
            help_text.push('\n');
        }
        help_text.push_str(&output.combined);
        let unresolved = missing_tokens(&help_text, &row.expected_tokens);
        if unresolved.is_empty() {
            break;
        }
    }

    if help_text.trim().is_empty() {
        return BinaryProbe {
            path: Some(path),
            version,
            version_flag,
            help_flag: None,
            missing_tokens: Vec::new(),
            error: Some(match help_error {
                Some(line) if !line.is_empty() => format!("help probe failed: {line}"),
                _ => "no successful --help/-h output".to_string(),
            }),
        };
    }

    BinaryProbe {
        path: Some(path),
        version,
        version_flag,
        help_flag,
        missing_tokens: missing_tokens(&help_text, &row.expected_tokens),
        error: None,
    }
}

fn missing_tokens(help: &str, expected: &[&'static str]) -> Vec<&'static str> {
    expected
        .iter()
        .copied()
        .filter(|token| !help_mentions(help, token))
        .collect()
}

/// Resolve `binary` in `bin_dir` first, then on `PATH`.
fn resolve_binary(binary: &str, bin_dir: Option<&Path>) -> Option<PathBuf> {
    let names: Vec<String> = if cfg!(windows) {
        vec![binary.to_string(), format!("{binary}.exe")]
    } else {
        vec![binary.to_string()]
    };
    if let Some(dir) = bin_dir {
        for name in &names {
            let candidate = dir.join(name);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
        return None;
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for name in &names {
            let candidate = dir.join(name);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|meta| meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

struct Captured {
    stdout: String,
    stderr: String,
    combined: String,
    status_success: bool,
}

/// Run one non-interactive probe argument and capture its combined output.
///
/// The child runs to completion. No kill deadline is imposed here: a slower
/// but viable `--version`/`--help` invocation is still a valid answer, and
/// cutting it off would turn a working surface into a false probe error.
/// Both pipes are drained on reader threads while waiting, so a child that
/// writes more than a pipe buffer cannot deadlock either.
fn run_capture(path: &Path, args: &[&str]) -> Result<Captured, String> {
    let mut child = Command::new(path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "stdout unavailable".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "stderr unavailable".to_string())?;
    let stdout_reader = std::thread::spawn(move || read_all(stdout));
    let stderr_reader = std::thread::spawn(move || read_all(stderr));

    let status = match child.wait() {
        Ok(status) => status,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_reader.join();
            let _ = stderr_reader.join();
            return Err(error.to_string());
        }
    };
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    let stdout = String::from_utf8_lossy(&stdout).into_owned();
    let stderr = String::from_utf8_lossy(&stderr).into_owned();
    let mut combined = stdout.clone();
    if !stderr.trim().is_empty() {
        if !combined.ends_with('\n') && !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&stderr);
    }
    Ok(Captured {
        stdout,
        stderr,
        combined,
        status_success: status.success(),
    })
}

fn read_all(mut reader: impl std::io::Read) -> Vec<u8> {
    let mut buffer = Vec::new();
    let _ = reader.read_to_end(&mut buffer);
    buffer
}

/// A version probe must return a version, not a help dump or a stack
/// trace. A digit-bearing dotted token or an explicit `version` word is the
/// conservative shape every probed banner uses.
fn looks_like_version(text: &str) -> bool {
    let lowercase = text.to_ascii_lowercase();
    if lowercase.contains("version") && lowercase.chars().any(|ch| ch.is_ascii_digit()) {
        return true;
    }
    text.split_whitespace()
        .any(|token| token.contains('.') && token.chars().any(|ch| ch.is_ascii_digit()))
}

fn first_line(stdout: &str, stderr: &str) -> String {
    let text = if stdout.trim().is_empty() {
        stderr
    } else {
        stdout
    };
    let line = text.lines().next().unwrap_or_default().trim();
    let capped: String = line.chars().take(200).collect();
    capped
}

/// Whether help output mentions `token` as a discrete command or flag.
///
/// Long flags are common enough to search as plain text; short flags and
/// bare subcommands need boundaries so `-p` does not match `--print` and
/// `exec` does not match `execute`.
fn help_mentions(help: &str, token: &str) -> bool {
    if token.starts_with("--") {
        return help.contains(token);
    }
    let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-';
    let bytes = help.as_bytes();
    let needle = token.as_bytes();
    if needle.is_empty() || needle.len() > bytes.len() {
        return false;
    }
    for start in 0..=bytes.len() - needle.len() {
        if &bytes[start..start + needle.len()] != needle {
            continue;
        }
        let before_ok = start == 0 || !is_word(bytes[start - 1]);
        let end = start + needle.len();
        let after_ok = end == bytes.len() || !is_word(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(year: i32, month: u32, day: u32) -> Date {
        Date { year, month, day }
    }

    #[test]
    fn strict_calendar_parser_rejects_impossible_days() {
        assert_eq!(Date::parse("2026-10-24"), Some(day(2026, 10, 24)));
        assert_eq!(Date::parse("2024-02-29"), Some(day(2024, 2, 29)));
        assert!(Date::parse("2026-02-29").is_none());
        assert!(Date::parse("2026-04-31").is_none());
        assert!(Date::parse("2026-13-01").is_none());
        assert!(Date::parse("2026-1-01").is_none());
        assert!(Date::parse("today").is_none());
    }

    #[test]
    fn civil_day_round_trips() {
        for days in [-719_468, -1, 0, 1, 10_000, 20_000, 20_300] {
            let date = Date::from_days(days).expect("representable day");
            assert_eq!(date.to_days(), days, "{date:?}");
        }
        assert_eq!(day(1970, 1, 1).to_days(), 0);
    }

    #[test]
    fn freshness_is_inclusive_and_never_counts_a_future_pin_as_fresh() {
        let today = day(2026, 10, 24);
        assert_eq!(
            freshness_of("2026-10-24", today, 14),
            (Freshness::Fresh, Some(0))
        );
        assert_eq!(
            freshness_of("2026-10-10", today, 14),
            (Freshness::Fresh, Some(14))
        );
        assert_eq!(
            freshness_of("2026-10-09", today, 14),
            (Freshness::Stale, Some(15))
        );
        assert_eq!(
            freshness_of("2026-10-25", today, 14),
            (Freshness::Future, Some(-1))
        );
        assert_eq!(
            freshness_of("yesterday", today, 14),
            (Freshness::Invalid, None)
        );
    }

    #[test]
    fn every_published_card_gets_a_row() {
        let rows = freshness_rows(day(2026, 10, 24), DEFAULT_WINDOW_DAYS);
        assert_eq!(rows.len(), 17, "one row per adapter crate");
        let mut names: Vec<_> = rows.iter().map(|row| row.name).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "antigravity",
                "claude",
                "codex",
                "commandcode",
                "copilot",
                "cursor",
                "devin",
                "dsh",
                "factory",
                "grok",
                "hermes",
                "kilocode",
                "kimicode",
                "kiro",
                "openclaw",
                "opencode",
                "pi",
            ]
        );
        for row in &rows {
            assert!(!row.binary.is_empty(), "{} has no binary", row.name);
            assert!(
                Date::parse(row.last_verified).is_some(),
                "{} last_verified {:?}",
                row.name,
                row.last_verified
            );
            assert!(!row.primary_lane.is_empty(), "{} has no lane", row.name);
            assert!(
                !row.expected_tokens.is_empty(),
                "{} declares no CLI tokens",
                row.name
            );
            assert!(
                row.expected_tokens.iter().all(|token| !token.is_empty()),
                "{} has an empty token",
                row.name
            );
        }
    }

    #[test]
    fn expected_tokens_follow_the_card_surface() {
        let codex = expected_tokens(crate::card("codex").unwrap());
        for token in ["app-server", "--stdio", "exec", "--json"] {
            assert!(codex.contains(&token), "codex missing {token:?}: {codex:?}");
        }
        // `sdk` and `rpc` are flag values, not stable surface.
        let dsh = expected_tokens(crate::card("dsh").unwrap());
        assert!(dsh.contains(&"--profile"), "{dsh:?}");
        assert!(dsh.contains(&"acp"), "{dsh:?}");
        assert!(!dsh.contains(&"sdk"), "{dsh:?}");
        let pi = expected_tokens(crate::card("pi").unwrap());
        assert!(pi.contains(&"--mode"), "{pi:?}");
    }

    #[test]
    fn version_shaped_output_is_required_for_a_version_probe() {
        assert!(looks_like_version("codex-cli 0.166.0-alpha.6"));
        assert!(looks_like_version("1.3.0"));
        assert!(looks_like_version("tool version 2026"));
        assert!(!looks_like_version("--print --mode rpc"));
        assert!(!looks_like_version("Error: EPERM"));
    }

    #[test]
    fn help_match_respects_flag_and_word_boundaries() {
        let help = "--print, -p  Print mode\n--stdio  Use stdio\nrun execute\nagent stdio\n";
        assert!(help_mentions(help, "--print"));
        assert!(help_mentions(help, "-p"));
        assert!(help_mentions(help, "--stdio"));
        assert!(help_mentions(help, "agent"));
        assert!(help_mentions(help, "stdio"));
        assert!(!help_mentions(help, "exec"));
        assert!(!help_mentions(help, "-r"));
        assert!(!help_mentions(help, "--json"));
    }

    #[test]
    fn drift_report_names_only_the_missing_token() {
        let codex = crate::card("codex").unwrap();
        let tokens = expected_tokens(codex);
        let help = tokens.join("\n");
        let missing: Vec<_> = tokens
            .iter()
            .copied()
            .filter(|token| !help_mentions(&help, token))
            .collect();
        assert!(missing.is_empty(), "{missing:?}");

        let without_stdio = help.replace("--stdio", "");
        let missing: Vec<_> = tokens
            .iter()
            .copied()
            .filter(|token| !help_mentions(&without_stdio, token))
            .collect();
        assert_eq!(missing, vec!["--stdio"]);
    }
}
