//! Who is out of quota, and until when: `<home>/availability.json`.
//!
//! Every run on the machine reads and writes this one file, so a provider
//! that one issue found out of quota is not tried by the next.
//!
//! Three sources. A call that fails with a usage limit sets the provider and
//! model aside: until the time the message names, when it names one, else
//! until the used-up window of a reading taken with the call resets, else
//! for a while, longer each time it happens again. Z.ai's plan can be read
//! directly, without spending anything, so GLM is set aside until the reset
//! time Z.ai names. Codex and Claude each say how much of the plan is used
//! as part of every call, so the reading taken after the last call is kept
//! too. A reading with room in every window ends the holds that usage limits
//! set before it, and so does a good reply.
//!
//! A call refused because the account has no credit is not a window that
//! passes with time. Every model of the provider is set aside for hours, or
//! until a good reply shows that it works again.

use super::lock;
use super::util;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// How long a provider is set aside after a usage limit, in minutes, when
/// nothing names a time: the first time, the second time in a row, and so
/// on. The last one repeats.
pub const WAITS: &[u64] = &[1, 5, 15, 30, 60];

/// A reset a message names is waited for with this much to spare: clocks
/// differ, and the message names the minute, not the second.
const NAMED_SPARE_SECONDS: u64 = 60;

/// A reset a message names holds for a day at most, so a message read
/// wrong can't keep a provider out for longer.
const NAMED_HOLDS_SECONDS: u64 = 24 * 3600;

/// A time of day this recently past still counts as today's: the reset it
/// names has just happened.
const JUST_PASSED_SECONDS: u64 = 15 * 60;

/// A reading this recent was taken with the call that hit the limit, so
/// its used-up window is the one the limit is about.
const READING_EXPLAINS_SECONDS: u64 = 600;

/// How long a provider with no credit is set aside, unless a good reply
/// shows it works before then. Credit does not come back on a schedule, so
/// after this a run tries once and finds out.
pub const NO_CREDIT_HOLDS_SECONDS: u64 = 6 * 3600;

/// Signs that an account has no credit or balance left, as Z.ai, Anthropic
/// and OpenAI word it. Paying is the only fix, so no window is waited for.
const NO_CREDIT_SIGNS: &[&str] = &[
    "insufficient balance",
    "no resource package",
    "recharge",
    "credit balance",
    "insufficient credit",
    "out of credits",
    "insufficient_quota",
    "exceeded your current quota",
    "billing",
    "payment required",
];

/// A quota reading is trusted this long before it is read again.
const QUOTA_FRESH_SECONDS: u64 = 60;

/// A reading taken from a call can only be renewed by another call. So it
/// sets a provider aside for an hour at most, even when the reset it names is
/// days away: after that one call is tried, and that call brings a new
/// reading. Otherwise one wrong reading could keep a provider out for a week.
const CALL_READING_HOLDS_SECONDS: u64 = 3600;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ledger {
    /// By `provider/model`.
    #[serde(default)]
    pub out: BTreeMap<String, Entry>,
    /// Quota readings, by provider.
    #[serde(default)]
    pub quota: BTreeMap<String, Reading>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Seconds since 1970. Past this, it may be tried again.
    pub until: u64,
    /// Limits hit in a row. A good reply ends the row.
    pub hits: u32,
    /// What the provider said.
    pub reason: String,
    /// When it was set aside.
    pub at: u64,
    /// Why. A file from an older build has none: a usage limit.
    #[serde(default, skip_serializing_if = "Why::is_limit")]
    pub why: Why,
}

/// Why a provider and model are set aside.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// A usage or rate limit, which passes with time.
    #[default]
    Limit,
    /// The account has no credit. Every model of the provider is out.
    NoCredit,
}

impl Why {
    fn is_limit(&self) -> bool {
        *self == Why::Limit
    }
}

/// What a provider's own quota report said.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    pub at: u64,
    /// One line per window, such as `5-hour window: 12% used`.
    pub windows: Vec<String>,
    /// Set when a window is used up: when it resets.
    pub out_until: Option<u64>,
    /// When the used-up window resets, as the provider named it, before the
    /// hour a reading from a call holds for at most. A limit hit with this
    /// reading waits for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets: Option<u64>,
    /// Every window it names has room, and the provider did not say a limit
    /// was reached. Such a reading ends the holds usage limits set before
    /// it. A file from an older build has none, which ends nothing.
    #[serde(default)]
    pub room: bool,
}

/// What `hit` decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    pub until: u64,
    pub how: How,
}

/// How a hold's length was decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// The message named when to try again.
    Named,
    /// A reading taken with the call named when its used-up window resets.
    Reading,
    /// Nothing named a time: longer for each limit in a row.
    Backoff,
    /// The account has no credit.
    NoCredit,
}

impl Held {
    /// What happened, for the run log.
    pub fn what(&self) -> &'static str {
        match self.how {
            How::NoCredit => "has no credit",
            _ => "hit a usage limit",
        }
    }

    /// For how long, and why that long, for the run log.
    pub fn told(&self, now: u64) -> String {
        let clock = util::clock(self.until);
        match self.how {
            How::Named => format!("Set aside until {clock}, the time it named"),
            How::Reading => format!("Set aside until {clock}, when its used-up window resets"),
            How::Backoff => format!("Set aside for {} s", self.until.saturating_sub(now)),
            How::NoCredit => format!("Set aside until a refresh shows it works, or until {clock}"),
        }
    }
}

/// A zone's offset from UTC at a moment, in seconds. No zone is this
/// machine's own.
pub type Offset = dyn Fn(u64, Option<&str>) -> Option<i64>;

/// The provider a `provider/model` key belongs to.
fn provider_of(key: &str) -> &str {
    key.split_once('/').map_or(key, |(provider, _)| provider)
}

pub fn file(home: &Path) -> PathBuf {
    home.join("availability.json")
}

/// A missing or unreadable file means nobody is known to be out.
pub fn load(home: &Path) -> Ledger {
    std::fs::read_to_string(file(home)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// Reads, changes and writes the file under a lock, so two runs don't lose
/// each other's entries.
fn change(home: &Path, edit: impl FnOnce(&mut Ledger)) -> Result<Ledger> {
    let _held = lock::acquire(home, "availability", &|| {})?;
    let mut ledger = load(home);
    edit(&mut ledger);
    std::fs::create_dir_all(home)?;
    std::fs::write(file(home), serde_json::to_string_pretty(&ledger)?).with_context(|| format!("writing {}", file(home).display()))?;
    Ok(ledger)
}

/// `FACTORY_RATE_WAIT_SECONDS`: every hold a failed call sets lasts this
/// long instead, whatever it named. For tests.
fn fixed_wait() -> Option<u64> {
    std::env::var("FACTORY_RATE_WAIT_SECONDS").ok().and_then(|v| v.parse::<u64>().ok())
}

/// How long to set aside for after this many limits in a row, when nothing
/// names a time.
pub fn wait_seconds(hits: u32) -> u64 {
    fixed_wait().unwrap_or_else(|| WAITS[(hits.saturating_sub(1) as usize).min(WAITS.len() - 1)] * 60)
}

/// Whether a failed call's message says the account has no credit.
pub fn no_credit(reason: &str) -> bool {
    let lower = reason.to_lowercase();
    NO_CREDIT_SIGNS.iter().any(|sign| lower.contains(sign))
}

/// What a hold is decided from, besides the message.
struct Known<'a> {
    now: u64,
    /// When the message says to try again, if it does.
    named: Option<u64>,
    /// The provider's latest reading.
    reading: Option<&'a Reading>,
    /// How long to wait after this many limits in a row.
    wait_for: &'a dyn Fn(u32) -> u64,
}

/// The entry after one more limit, given what was known before. In order:
/// a time the message names, no credit, the reset of the window a reading
/// taken with the call found used up, and last the wait for this many
/// limits in a row.
fn after_limit(before: Option<&Entry>, reason: &str, known: &Known) -> (Entry, How) {
    let now = known.now;
    let hits = before.map_or(0, |entry| entry.hits) + 1;
    let explained = known.reading.filter(|reading| now.saturating_sub(reading.at) <= READING_EXPLAINS_SECONDS).and_then(|reading| reading.resets).filter(|at| *at > now);
    let (until, how) = if let Some(at) = known.named {
        ((at + NAMED_SPARE_SECONDS).clamp(now + NAMED_SPARE_SECONDS, now + NAMED_HOLDS_SECONDS), How::Named)
    } else if no_credit(reason) {
        (now + NO_CREDIT_HOLDS_SECONDS, How::NoCredit)
    } else if let Some(at) = explained {
        (held_until(Some(at), now), How::Reading)
    } else {
        (now + (known.wait_for)(hits), How::Backoff)
    };
    let why = if how == How::NoCredit { Why::NoCredit } else { Why::Limit };
    (Entry { until, hits, reason: reason.chars().take(240).collect(), at: now, why }, how)
}

/// Records that a call hit a usage limit, or was refused for want of
/// credit. Returns until when the provider and model are set aside, and why
/// that long.
pub fn hit(home: &Path, key: &str, reason: &str) -> Result<Held> {
    let now = util::now_secs();
    // Read before the file is locked: it may ask `date`.
    let named = named_reset(reason, now, &zone_offset);
    let mut held = Held { until: now, how: How::Backoff };
    change(home, |ledger| {
        let (mut entry, mut how) = {
            let known = Known { now, named, reading: ledger.quota.get(provider_of(key)), wait_for: &wait_seconds };
            after_limit(ledger.out.get(key), reason, &known)
        };
        if let Some(seconds) = fixed_wait() {
            entry.until = now + seconds;
            if how != How::NoCredit {
                how = How::Backoff;
            }
        }
        held = Held { until: entry.until, how };
        ledger.out.insert(key.to_string(), entry);
    })?;
    Ok(held)
}

/// Records a good reply: the provider and model are back, and the next
/// limit counts as the first again. A good reply also shows the account has
/// credit, so no model of the provider stays out for want of it.
pub fn back(home: &Path, key: &str) -> Result<()> {
    let ends = |ledger: &Ledger| -> Vec<String> {
        ledger.out.iter().filter(|(other, entry)| other.as_str() == key || (entry.why == Why::NoCredit && provider_of(other) == provider_of(key))).map(|(other, _)| other.clone()).collect()
    };
    if !ends(&load(home)).is_empty() {
        change(home, |ledger| {
            for other in ends(ledger) {
                ledger.out.remove(&other);
            }
        })?;
    }
    Ok(())
}

impl Ledger {
    /// Until when a provider and model are out, if they still are.
    pub fn out_until(&self, provider: &str, key: &str, now: u64) -> Option<u64> {
        self.hold(provider, key, now).map(|(until, _)| until)
    }

    /// Until when a provider and model are out, and why, if they still are.
    /// No credit is the reason whenever it is one: waiting does not fix it.
    pub fn hold(&self, provider: &str, key: &str, now: u64) -> Option<(u64, Why)> {
        let limited = self.out.get(key).map(|entry| entry.until);
        let used_up = self.quota.get(provider).and_then(|reading| reading.out_until);
        let broke = self.no_credit(provider, now).map(|entry| entry.until);
        let until = limited.into_iter().chain(used_up).chain(broke).filter(|until| *until > now).max()?;
        Some((until, if broke.is_some() { Why::NoCredit } else { Why::Limit }))
    }

    /// While a provider is out for want of credit, the entry that says so.
    /// It puts every model of the provider out.
    pub fn no_credit(&self, provider: &str, now: u64) -> Option<&Entry> {
        self.out.iter().filter(|(key, entry)| entry.why == Why::NoCredit && entry.until > now && provider_of(key) == provider).map(|(_, entry)| entry).max_by_key(|entry| entry.until)
    }

    /// What a provider is held by now: each `provider/model` it can't be
    /// called with, and `plan` when a reading found its plan used up.
    pub fn holding(&self, provider: &str, now: u64) -> Vec<String> {
        let mut held: Vec<String> = self.out.iter().filter(|(key, entry)| entry.until > now && provider_of(key) == provider).map(|(key, _)| key.clone()).collect();
        if self.quota.get(provider).and_then(|reading| reading.out_until).is_some_and(|until| until > now) {
            held.push("plan".to_string());
        }
        held
    }
}

/// Ends the holds usage limits set on a provider before a reading with room
/// was taken at `at`. The limits in a row are still counted, so a call that
/// hits one again waits longer. Only a good reply ends the row, and only a
/// good reply ends a hold for want of credit: a window with room says
/// nothing about the balance.
fn lift(ledger: &mut Ledger, provider: &str, at: u64) {
    for (key, entry) in ledger.out.iter_mut() {
        if entry.why == Why::Limit && provider_of(key) == provider && entry.at <= at && entry.until > at {
            entry.until = at;
        }
    }
}

/// When a usage-limit message says to try again, in seconds since 1970.
/// The formats are the programs' own and not documented:
///
/// - Codex: `try again at 9:36 AM`, in this machine's local time, or
///   `try again at Dec 18th, 2026 9:36 AM` when that is not today. Older
///   versions: `try again in 2 hours 5 minutes`.
/// - Claude Code: `resets 3pm (America/Denver)`, `resets Dec 20, 3pm`,
///   `Your limit will reset at 3pm`. Older versions:
///   `Claude AI usage limit reached|1765000000`.
///
/// A time of day with no date is its next occurrence, so within a day. A
/// zone in brackets is used when this machine knows it, else the machine's.
pub fn named_reset(reason: &str, now: u64, offset: &Offset) -> Option<u64> {
    let lower = reason.to_ascii_lowercase();
    if let Some(at) = lower.find("limit reached|") {
        let mut words = Words { text: &lower, at: at + "limit reached|".len() };
        if let Some((seconds, digits @ 9..)) = words.number() {
            return Some(if digits >= 13 { seconds / 1000 } else { seconds });
        }
    }
    for phrase in ["try again", "reset"] {
        // Only the whole word: not the end of `preset`.
        let starts = lower.match_indices(phrase).map(|(start, _)| start).filter(|start| !lower[..*start].ends_with(|c: char| c.is_ascii_alphabetic()));
        for start in starts {
            let mut words = Words { text: &lower, at: start + phrase.len() };
            if phrase == "reset" {
                words.eat("s");
            }
            words.spaces();
            let found = if words.eat("in ") {
                span(&mut words).map(|seconds| now + seconds)
            } else {
                words.eat("at ");
                words.spaces();
                clock_time(&mut words, reason).and_then(|named| to_moment(&named, now, offset))
            };
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

/// A message, lower-cased, read word by word.
struct Words<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Words<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn spaces(&mut self) {
        while let Some(c) = self.rest().chars().next().filter(|c| c.is_whitespace()) {
            self.at += c.len_utf8();
        }
    }

    fn eat(&mut self, word: &str) -> bool {
        let found = self.rest().starts_with(word);
        if found {
            self.at += word.len();
        }
        found
    }

    /// A number, and how many digits it had.
    fn number(&mut self) -> Option<(u64, usize)> {
        let digits = self.rest().bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || digits > 15 {
            return None;
        }
        let value = self.rest()[..digits].parse().ok()?;
        self.at += digits;
        Some((value, digits))
    }

    fn letters(&mut self) -> &'a str {
        let count = self.rest().bytes().take_while(u8::is_ascii_alphabetic).count();
        let word = &self.text[self.at..self.at + count];
        self.at += count;
        word
    }

    /// Whether a word goes on here, so what was read was only its start.
    fn in_word(&self) -> bool {
        self.rest().starts_with(|c: char| c.is_ascii_alphanumeric())
    }
}

/// A time named in a message: a date when it has one, the minute of the
/// day, and the zone in brackets after it.
#[derive(Debug, PartialEq, Eq)]
struct Named {
    /// Year, when named, month and day.
    date: Option<(Option<i64>, u32, u32)>,
    minute: i64,
    zone: Option<String>,
}

const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];

/// `9:36 AM`, `3pm`, `15:10`, `Dec 20, 3pm`, `Dec 18th, 2026 9:36 AM`,
/// each with an optional `(Zone/Name)` after it.
fn clock_time(words: &mut Words, original: &str) -> Option<Named> {
    let start = words.at;
    let word = words.letters();
    let month = (word.len() >= 3).then(|| MONTHS.iter().position(|month| month.starts_with(word))).flatten();
    let date = match month {
        Some(month) => {
            words.spaces();
            let (day, _) = words.number().filter(|(day, digits)| (1..=31).contains(day) && *digits <= 2)?;
            let _ = ["st", "nd", "rd", "th"].iter().any(|suffix| words.eat(suffix));
            words.eat(",");
            words.spaces();
            let before_year = words.at;
            let year = match words.number() {
                Some((year, 4)) if !words.rest().starts_with(':') => Some(year as i64),
                _ => {
                    words.at = before_year;
                    None
                }
            };
            words.eat(",");
            words.spaces();
            if words.eat("at ") {
                words.spaces();
            }
            Some((year, month as u32 + 1, day as u32))
        }
        None => {
            words.at = start;
            None
        }
    };
    let (hour, _) = words.number().filter(|(hour, digits)| *hour <= 23 && *digits <= 2)?;
    let minutes = if words.eat(":") { Some(words.number().filter(|(minute, digits)| *minute <= 59 && *digits == 2)?.0) } else { None };
    words.spaces();
    let half = if words.eat("am") || words.eat("a.m.") {
        Some(0)
    } else if words.eat("pm") || words.eat("p.m.") {
        Some(12)
    } else {
        None
    };
    if words.in_word() {
        return None;
    }
    let hour = match half {
        Some(add) if (1..=12).contains(&hour) => hour % 12 + add,
        // A 24-hour clock names its minutes.
        None if minutes.is_some() => hour,
        _ => return None,
    };
    words.spaces();
    let zone = if words.eat("(") {
        let rest = &original[words.at..];
        rest.find(')').map(|end| rest[..end].trim().to_string()).filter(|zone| !zone.is_empty())
    } else {
        None
    };
    Some(Named { date, minute: (hour * 60 + minutes.unwrap_or(0)) as i64, zone })
}

/// `2 hours 5 minutes`, `3 days, 1 hour and 20 minutes`, `45m`.
fn span(words: &mut Words) -> Option<u64> {
    let mut total: Option<u64> = None;
    loop {
        words.spaces();
        let start = words.at;
        let Some((count, _)) = words.number() else { break };
        words.spaces();
        let unit = match words.letters() {
            "d" | "day" | "days" => 86_400,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            "s" | "sec" | "secs" | "second" | "seconds" => 1,
            _ => {
                words.at = start;
                break;
            }
        };
        total = Some(total.unwrap_or(0) + count.saturating_mul(unit));
        words.eat(",");
        words.spaces();
        words.eat("and ");
    }
    total
}

/// Days since 1970 of a calendar date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let month = i64::from(month);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// A wall-clock time in a zone, as seconds since 1970. Asked twice, so the
/// offset is the one in force at that time, not now: across a change to or
/// from summer time they differ by an hour.
fn from_wall(wall: i64, zone: Option<&str>, offset: &Offset) -> Option<u64> {
    let first = wall - offset(u64::try_from(wall).ok()?, zone)?;
    let second = wall - offset(u64::try_from(first).ok()?, zone)?;
    u64::try_from(second).ok()
}

/// The moment a named time means: the first that is not more than a few
/// minutes past.
fn to_moment(named: &Named, now: u64, offset: &Offset) -> Option<u64> {
    let zone = named.zone.as_deref();
    let local_now = now as i64 + offset(now, zone)?;
    let today = local_now.div_euclid(86_400);
    let days: Vec<i64> = match named.date {
        None => vec![today - 1, today, today + 1],
        Some((Some(year), month, day)) => vec![days_from_civil(year, month, day)],
        Some((None, month, day)) => {
            // The year it is now, near enough. The years before and after
            // cover a date named across New Year.
            let year = 1970 + (today * 400).div_euclid(146_097);
            (year - 1..=year + 1).map(|year| days_from_civil(year, month, day)).collect()
        }
    };
    days.into_iter().filter_map(|day| from_wall(day * 86_400 + named.minute * 60, zone, offset)).find(|at| at + JUST_PASSED_SECONDS >= now)
}

/// A zone's offset from UTC at a moment, in seconds, as `date` says: it
/// knows this machine's zone rules. A zone this machine does not know
/// counts as its own.
fn zone_offset(at: u64, zone: Option<&str>) -> Option<i64> {
    let zone = zone.filter(|zone| zone.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b)) && !zone.starts_with('/') && Path::new("/usr/share/zoneinfo").join(zone).is_file());
    // BSD date, as on macOS, takes `-r seconds`. GNU date takes `-d @seconds`.
    for args in [["-r".to_string(), at.to_string(), "+%z".to_string()], ["-d".to_string(), format!("@{at}"), "+%z".to_string()]] {
        let mut date = Command::new("/bin/date");
        date.args(&args).stdin(Stdio::null()).stderr(Stdio::null());
        if let Some(zone) = zone {
            date.env("TZ", zone);
        }
        let Ok(output) = date.output() else { continue };
        if let Some(offset) = output.status.success().then(|| parse_offset(String::from_utf8_lossy(&output.stdout).trim())).flatten() {
            return Some(offset);
        }
    }
    None
}

/// `-0700` as seconds.
fn parse_offset(text: &str) -> Option<i64> {
    let sign = match text.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let digits = &text[1..];
    if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(sign * (digits[..2].parse::<i64>().ok()? * 3600 + digits[2..].parse::<i64>().ok()? * 60))
}

/// What a window of this many minutes is called.
fn window_of_minutes(minutes: u64) -> String {
    match minutes {
        300 => "5-hour window".to_string(),
        10_080 => "weekly window".to_string(),
        m if m % 1440 == 0 => format!("{}-day window", m / 1440),
        m if m % 60 == 0 => format!("{}-hour window", m / 60),
        m => format!("{m}-minute window"),
    }
}

/// Until when a used-up window read from a call sets the provider aside.
fn held_until(resets: Option<u64>, now: u64) -> u64 {
    let limit = now + CALL_READING_HOLDS_SECONDS;
    resets.filter(|at| *at > now).map_or(limit, |at| at.min(limit))
}

/// What Codex writes into its own session file after each reply: how much
/// of each window of the plan is used. The format is Codex's own and is not
/// documented, so anything unexpected gives no reading.
pub fn read_codex(limits: &Value, now: u64) -> Option<Reading> {
    let mut windows = Vec::new();
    let mut out_until: Option<u64> = None;
    let mut full_resets: Option<u64> = None;
    let reached = limits.get("rate_limit_reached_type").is_some_and(|kind| !kind.is_null());
    // Which window the limit was reached in, when Codex names it.
    let reached_in = limits.get("rate_limit_reached_type").and_then(Value::as_str).unwrap_or("");
    for name in ["primary", "secondary"] {
        let Some(window) = limits.get(name).filter(|window| window.is_object()) else { continue };
        let Some(percent) = window.get("used_percent").and_then(Value::as_f64) else { continue };
        let resets = window.get("resets_at").and_then(Value::as_u64).or_else(|| window.get("resets_in_seconds").and_then(Value::as_u64).map(|seconds| now + seconds));
        let title = window.get("window_minutes").and_then(Value::as_u64).map_or_else(|| format!("{name} window"), window_of_minutes);
        let reset = resets.map_or(String::new(), |at| format!(", resets {}", util::clock(at)));
        windows.push(format!("{title}: {percent:.0}% used{reset}"));
        if percent >= 100.0 || reached_in.contains(name) {
            let until = held_until(resets, now);
            out_until = Some(out_until.map_or(until, |known| known.max(until)));
            if let Some(at) = resets {
                full_resets = Some(full_resets.map_or(at, |known| known.max(at)));
            }
        }
    }
    if windows.is_empty() {
        return None;
    }
    let room = !reached && out_until.is_none();
    if reached && out_until.is_none() {
        out_until = Some(held_until(None, now));
    }
    if let Some(plan) = limits.get("plan_type").and_then(Value::as_str) {
        windows.push(format!("plan: {plan}"));
    }
    Some(Reading { at: now, windows, out_until, resets: full_resets, room })
}

/// The `rate_limit_info` of the event Claude prints with each reply in its
/// streaming format. `utilization` is a fraction of the window, and `status`
/// is `allowed`, `allowed_warning` or `rejected`. Only a rejected 5-hour or
/// weekly window puts the whole provider out: a window for one model leaves
/// the others usable, and the failed call itself sets that model aside.
pub fn read_claude(info: &Value, now: u64) -> Option<Reading> {
    let title = |kind: &str| match kind {
        "five_hour" => "5-hour window".to_string(),
        "seven_day" => "weekly window".to_string(),
        "seven_day_opus" => "weekly window for opus".to_string(),
        "seven_day_sonnet" => "weekly window for sonnet".to_string(),
        other => format!("{} window", other.replace('_', " ")),
    };
    let mut windows = Vec::new();
    let mut out_until: Option<u64> = None;
    let mut full_resets: Option<u64> = None;
    // Room means the call was let through and no window, not even one
    // model's, is used up.
    let mut room = info.get("status").and_then(Value::as_str) != Some("rejected");
    let mut add = |kind: &str, window: &Value| {
        let status = window.get("status").and_then(Value::as_str).unwrap_or("");
        let resets = window.get("resetsAt").and_then(Value::as_u64);
        if status == "rejected" || window.get("utilization").and_then(Value::as_f64).is_some_and(|fraction| fraction >= 1.0) {
            room = false;
        }
        let used = match window.get("utilization").and_then(Value::as_f64) {
            Some(fraction) => format!("{:.0}% used", fraction * 100.0),
            None if status == "rejected" => "used up".to_string(),
            None if status == "allowed_warning" => "close to its limit".to_string(),
            None => "in use".to_string(),
        };
        let rejected = if status == "rejected" && !used.ends_with("used up") { ", used up" } else { "" };
        let reset = resets.map_or(String::new(), |at| format!(", resets {}", util::clock(at)));
        windows.push(format!("{}: {used}{rejected}{reset}", title(kind)));
        if status == "rejected" && matches!(kind, "five_hour" | "seven_day") {
            let until = held_until(resets, now);
            out_until = Some(out_until.map_or(until, |known| known.max(until)));
            if let Some(at) = resets {
                full_resets = Some(full_resets.map_or(at, |known| known.max(at)));
            }
        }
    };
    match info.get("unifiedWindows").and_then(Value::as_object) {
        // Every window of the plan at once, when the program gives them.
        Some(all) if !all.is_empty() => all.iter().for_each(|(kind, window)| add(kind, window)),
        // Otherwise the one window the event is about.
        _ => add(info.get("rateLimitType").and_then(Value::as_str)?, info),
    }
    Some(Reading { at: now, windows, out_until, resets: full_resets, room })
}

/// Keeps the reading a call or a report brought back. A reading with room
/// in every window lets the provider back: the holds usage limits set on it
/// before the reading end.
pub fn note(home: &Path, provider: &str, reading: Reading) -> Result<()> {
    change(home, |ledger| {
        if reading.room {
            lift(ledger, provider, reading.at);
        }
        ledger.quota.insert(provider.to_string(), reading);
    })?;
    Ok(())
}

/// Z.ai's quota report, turned into a reading. Token windows only: the
/// monthly tool quota does not stop a coding call.
pub fn read_zai(body: &Value, now: u64) -> Option<Reading> {
    let limits = body.get("data")?.get("limits")?.as_array()?;
    let mut windows = Vec::new();
    let mut out_until: Option<u64> = None;
    let mut full_resets: Option<u64> = None;
    for limit in limits.iter().filter(|limit| limit.get("type").and_then(Value::as_str) == Some("TOKENS_LIMIT")) {
        let percent = limit.get("percentage").and_then(Value::as_f64).unwrap_or(0.0);
        let resets = limit.get("nextResetTime").and_then(Value::as_u64).map(|ms| ms / 1000);
        let name = match limit.get("unit").and_then(Value::as_u64) {
            Some(3) => "5-hour window".to_string(),
            Some(6) => "weekly window".to_string(),
            other => format!("window of unit {}", other.map_or("?".to_string(), |unit| unit.to_string())),
        };
        let reset = resets.map_or(String::new(), |at| format!(", resets {}", util::clock(at)));
        windows.push(format!("{name}: {percent:.0}% used{reset}"));
        if percent >= 100.0 {
            // No reset time given: look again in a quarter of an hour.
            let until = resets.filter(|at| *at > now).unwrap_or(now + 900);
            out_until = Some(out_until.map_or(until, |known| known.max(until)));
            if let Some(at) = resets {
                full_resets = Some(full_resets.map_or(at, |known| known.max(at)));
            }
        }
    }
    if windows.is_empty() {
        return None;
    }
    Some(Reading { at: now, windows, room: out_until.is_none(), out_until, resets: full_resets })
}

/// Asks Z.ai how much of the plan is used. The shell reads the key from the
/// env file and hands it to curl on its standard input, so the key is never
/// in the engine and never on a command line.
const ASK_ZAI: &str = r#"[ -r "$0" ] || exit 97; set -a; . "$0"; set +a; printf 'header = "Authorization: Bearer %s"\n' "$ANTHROPIC_AUTH_TOKEN" | curl -s --max-time 20 -K - https://api.z.ai/api/monitor/usage/quota/limit"#;

fn ask_zai(env_file: &Path) -> Option<Value> {
    let output = Command::new("sh").arg("-c").arg(ASK_ZAI).arg(env_file).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

/// Brings a provider's quota reading up to date, when it is older than a
/// minute. A reading that can't be had changes nothing: a usage limit will
/// still be noticed when a call hits it.
pub fn refresh_zai(home: &Path, provider: &str, env_file: &Path) -> Result<()> {
    let now = util::now_secs();
    if load(home).quota.get(provider).is_some_and(|reading| now.saturating_sub(reading.at) < QUOTA_FRESH_SECONDS) {
        return Ok(());
    }
    read_zai_now(home, provider, env_file).map(|_| ())
}

/// Asks Z.ai now, however fresh the last reading is. Returns the reading,
/// or None when Z.ai gave nothing that can be read.
pub fn read_zai_now(home: &Path, provider: &str, env_file: &Path) -> Result<Option<Reading>> {
    let Some(reading) = ask_zai(env_file).and_then(|body| read_zai(&body, util::now_secs())) else {
        return Ok(None);
    };
    note(home, provider, reading.clone())?;
    Ok(Some(reading))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minutes(hits: u32) -> u64 {
        WAITS[(hits as usize - 1).min(WAITS.len() - 1)] * 60
    }

    /// America/Denver: UTC-6 in summer time, which in 2026 runs from
    /// 8 March 09:00 UTC to 1 November 08:00 UTC, and UTC-7 otherwise.
    fn denver(at: u64, _zone: Option<&str>) -> Option<i64> {
        let summer = (1_772_960_400..1_793_520_000).contains(&at);
        Some(if summer { -6 * 3600 } else { -7 * 3600 })
    }

    fn utc(_at: u64, _zone: Option<&str>) -> Option<i64> {
        Some(0)
    }

    /// What `hit` decides at `now`, in Denver, with no reading.
    fn after(before: Option<&Entry>, reason: &str, now: u64) -> (Entry, How) {
        after_limit(before, reason, &Known { now, named: named_reset(reason, now, &denver), reading: None, wait_for: &minutes })
    }

    #[test]
    fn each_limit_in_a_row_sets_aside_for_longer() {
        let (first, how) = after(None, "usage limit", 1000);
        assert_eq!((first.until, first.hits, how), (1060, 1, How::Backoff));
        let (second, _) = after(Some(&first), "usage limit", 1100);
        assert_eq!((second.until, second.hits), (1100 + 300, 2));
        // The last wait repeats.
        let late = Entry { hits: 40, ..second };
        assert_eq!(after(Some(&late), "usage limit", 0).0.until, 3600);
    }

    #[test]
    fn a_provider_is_out_until_its_latest_reason_ends() {
        let mut ledger = Ledger::default();
        ledger.out.insert("glm/glm-5.3".into(), Entry { until: 500, hits: 1, reason: "429".into(), at: 440, ..Entry::default() });
        assert_eq!(ledger.out_until("glm", "glm/glm-5.3", 499), Some(500));
        assert_eq!(ledger.out_until("glm", "glm/glm-5.3", 500), None);
        // Another model of the same provider is not out because of it.
        assert_eq!(ledger.out_until("glm", "glm/glm-5.3-flash", 100), None);
        // A used-up plan puts every model of the provider out.
        ledger.quota.insert("glm".into(), Reading { at: 100, windows: Vec::new(), out_until: Some(900), ..Reading::default() });
        assert_eq!(ledger.out_until("glm", "glm/glm-5.3-flash", 100), Some(900));
        assert_eq!(ledger.out_until("glm", "glm/glm-5.3", 100), Some(900));
        assert_eq!(ledger.out_until("claude", "claude/opus", 100), None);
    }

    #[test]
    fn a_zai_report_says_how_full_each_window_is_and_when_it_resets() {
        let body = serde_json::json!({"code": 200, "data": {"level": "max", "limits": [
            {"type": "TOKENS_LIMIT", "unit": 3, "number": 5, "percentage": 12, "nextResetTime": 1_795_582_878_265u64},
            {"type": "TOKENS_LIMIT", "unit": 6, "number": 1, "percentage": 3, "nextResetTime": 1_796_169_663_983u64},
            {"type": "TIME_LIMIT", "unit": 5, "percentage": 100, "nextResetTime": 1_797_206_463_998u64}
        ]}});
        let reading = read_zai(&body, 1_795_570_000).unwrap();
        assert_eq!(reading.out_until, None);
        assert_eq!(reading.windows, ["5-hour window: 12% used, resets 2026-11-25 05:01 UTC", "weekly window: 3% used, resets 2026-12-02 00:01 UTC"]);

        // A full window puts the provider out until that window resets. The
        // tool quota, a different kind of limit, never does.
        let full = serde_json::json!({"data": {"limits": [
            {"type": "TOKENS_LIMIT", "unit": 3, "percentage": 100, "nextResetTime": 1_795_582_878_265u64},
            {"type": "TOKENS_LIMIT", "unit": 6, "percentage": 40, "nextResetTime": 1_796_169_663_983u64}
        ]}});
        assert_eq!(read_zai(&full, 1_795_570_000).unwrap().out_until, Some(1_795_582_878));
        // With no reset time, look again in a quarter of an hour.
        let no_time = serde_json::json!({"data": {"limits": [{"type": "TOKENS_LIMIT", "unit": 3, "percentage": 100}]}});
        assert_eq!(read_zai(&no_time, 1000).unwrap().out_until, Some(1900));
        assert_eq!(read_zai(&serde_json::json!({"code": 401}), 0), None);
    }

    #[test]
    fn a_codex_reading_says_how_full_each_window_is() {
        // What Codex 0.169 wrote into a session file after a real call.
        let real = serde_json::json!({"limit_id": "codex", "limit_name": null, "primary": {"used_percent": 2.0, "window_minutes": 10080, "resets_at": 1_796_115_245u64}, "secondary": null,
            "credits": {"has_credits": false, "unlimited": false, "balance": "0"}, "individual_limit": null, "spend_control_reached": null, "plan_type": "prolite", "rate_limit_reached_type": null});
        let reading = read_codex(&real, 1_795_583_000).unwrap();
        assert_eq!(reading.windows, ["weekly window: 2% used, resets 2026-12-01 08:54 UTC", "plan: prolite"]);
        assert_eq!((reading.at, reading.out_until), (1_795_583_000, None));

        // Two windows, one of them full. It resets in two hours, but a reading
        // from a call holds for an hour at most: then a call is tried again.
        let full = serde_json::json!({"primary": {"used_percent": 100.0, "window_minutes": 300, "resets_in_seconds": 7200}, "secondary": {"used_percent": 41.5, "window_minutes": 10080, "resets_at": 5000}});
        let reading = read_codex(&full, 1000).unwrap();
        assert_eq!(reading.windows[0], "5-hour window: 100% used, resets 1970-01-01 02:16 UTC");
        assert_eq!(reading.windows[1], "weekly window: 42% used, resets 1970-01-01 01:23 UTC");
        assert_eq!(reading.out_until, Some(1000 + 3600));
        // A reset that is nearer than an hour is used as it is.
        let soon = serde_json::json!({"primary": {"used_percent": 100.0, "window_minutes": 300, "resets_at": 1600}});
        assert_eq!(read_codex(&soon, 1000).unwrap().out_until, Some(1600));
        // Codex says a limit was reached without a full window: still out.
        let reached = serde_json::json!({"primary": {"used_percent": 97.0, "window_minutes": 45}, "rate_limit_reached_type": "primary"});
        let reading = read_codex(&reached, 1000).unwrap();
        assert_eq!((reading.windows[0].as_str(), reading.out_until), ("45-minute window: 97% used", Some(4600)));
        // Nothing it can read is no reading, not a wrong one.
        assert_eq!(read_codex(&serde_json::json!({"primary": null, "secondary": null}), 0), None);
        assert_eq!(read_codex(&serde_json::json!({"primary": {"window_minutes": 300}}), 0), None);
    }

    #[test]
    fn a_claude_reading_takes_fractions_and_only_a_plan_wide_rejection_puts_it_out() {
        // What Claude Code 2.1.330 printed with a real reply.
        let real = serde_json::json!({"status": "allowed", "resetsAt": 1_795_590_000u64, "rateLimitType": "five_hour", "overageStatus": "rejected", "isUsingOverage": false,
            "unifiedWindows": {"five_hour": {"utilization": 0.36, "resetsAt": 1_795_590_000u64, "status": "allowed"}, "seven_day": {"utilization": 0.36, "resetsAt": 1_795_960_800u64, "status": "allowed"}}});
        let reading = read_claude(&real, 1_795_583_000).unwrap();
        assert_eq!(reading.windows, ["5-hour window: 36% used, resets 2026-11-25 07:00 UTC", "weekly window: 36% used, resets 2026-11-29 14:00 UTC"]);
        assert_eq!(reading.out_until, None);

        // The older shape: one window, the one the event is about.
        let single = serde_json::json!({"status": "allowed_warning", "resetsAt": 5000, "rateLimitType": "seven_day", "utilization": 0.915});
        assert_eq!(read_claude(&single, 1000).unwrap().windows, ["weekly window: 92% used, resets 1970-01-01 01:23 UTC"]);
        let bare = serde_json::json!({"status": "allowed_warning", "rateLimitType": "five_hour"});
        assert_eq!(read_claude(&bare, 1000).unwrap().windows, ["5-hour window: close to its limit"]);

        // A rejected 5-hour window puts the provider out until it resets.
        let rejected = serde_json::json!({"status": "rejected", "resetsAt": 2500, "rateLimitType": "five_hour"});
        let reading = read_claude(&rejected, 1000).unwrap();
        assert_eq!((reading.windows[0].as_str(), reading.out_until), ("5-hour window: used up, resets 1970-01-01 00:41 UTC", Some(2500)));
        // A window for one model does not: the other models are still usable.
        let opus = serde_json::json!({"status": "rejected", "unifiedWindows": {"five_hour": {"utilization": 0.5, "status": "allowed"}, "seven_day_opus": {"utilization": 1.0, "resetsAt": 9000, "status": "rejected"}}});
        let reading = read_claude(&opus, 1000).unwrap();
        assert_eq!(reading.windows, ["5-hour window: 50% used", "weekly window for opus: 100% used, used up, resets 1970-01-01 02:30 UTC"]);
        assert_eq!(reading.out_until, None);
        assert_eq!(read_claude(&serde_json::json!({"status": "allowed"}), 0), None);
    }

    #[test]
    fn a_reading_from_a_call_is_kept_and_replaced_by_the_next() {
        let home = std::env::temp_dir().join(format!("factory-ledger-note-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        note(&home, "chatgpt", Reading { at: 10, windows: vec!["weekly window: 2% used".into()], out_until: None, ..Reading::default() }).unwrap();
        note(&home, "chatgpt", Reading { at: 20, windows: vec!["weekly window: 100% used".into()], out_until: Some(900), ..Reading::default() }).unwrap();
        let ledger = load(&home);
        assert_eq!(ledger.quota["chatgpt"].at, 20);
        // Every model of the provider is out until then.
        assert_eq!(ledger.out_until("chatgpt", "chatgpt/gpt-x", 100), Some(900));
        assert_eq!(ledger.out_until("chatgpt", "chatgpt/gpt-x", 900), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn hits_and_good_replies_are_kept_across_processes() {
        let home = std::env::temp_dir().join(format!("factory-ledger-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(load(&home), Ledger::default());
        let held = hit(&home, "chatgpt/gpt-x", "You have hit your usage limit").unwrap();
        let now = util::now_secs();
        assert!(held.until >= now && load(&home).out["chatgpt/gpt-x"].hits == 1);
        hit(&home, "chatgpt/gpt-x", "again").unwrap();
        assert_eq!(load(&home).out["chatgpt/gpt-x"].hits, 2);
        back(&home, "chatgpt/gpt-x").unwrap();
        assert!(load(&home).out.is_empty());
        back(&home, "never/seen").unwrap();
        let _ = std::fs::remove_dir_all(&home);
    }

    /// What Codex 0.172 said on 2026-12-17, as the run recorded it.
    const CODEX_LIMIT: &str = "codex exited with Some(1): codex reported an error: You’ve hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit https://chatgpt.com/settings/usage to purchase more credits or try again at 9:36 AM.";

    /// What GLM said through the Claude program the same day.
    const GLM_NO_CREDIT: &str = "claude exited with Some(1): claude reported an error: API Error: Request rejected (429) · [1113][Insufficient balance or no resource package. Please recharge.][2026121800561894b207bf430546e6]";

    #[test]
    fn a_time_of_day_in_a_message_is_its_next_occurrence_in_local_time() {
        // 2026-12-17 16:01 UTC, 9:01 in Denver: 9:36 is 16:36 UTC.
        assert_eq!(named_reset(CODEX_LIMIT, 1_797_523_265, &denver), Some(1_797_525_360));
        assert_eq!(named_reset("You have hit your usage limit. Try again at 3:10 PM.", 0, &utc), Some(15 * 3600 + 600));
        // Before midnight, a time after it is tomorrow's: 23:50 to 00:05.
        assert_eq!(named_reset("try again at 12:05 AM", 1_797_576_600, &denver), Some(1_797_577_500));
        // After midnight, a time before it is today's: 00:10 to 23:50.
        assert_eq!(named_reset("try again at 11:50 PM", 1_797_577_800, &denver), Some(1_797_663_000));
        // A time just past is today's, so the reset has happened. One that
        // is well past is tomorrow's.
        assert_eq!(named_reset("try again at 9:36 AM", 1_797_525_450, &denver), Some(1_797_525_360));
        assert_eq!(named_reset("try again at 9:36 AM", 1_797_526_800, &denver), Some(1_797_611_760));
        // Summer time ends overnight on 1 November: at 1:30 summer time,
        // 9:36 is in winter time, so 16:36 UTC, not 15:36.
        assert_eq!(named_reset("try again at 9:36 AM", 1_793_518_200, &denver), Some(1_793_550_960));
        // It starts on 8 March: at 1:30 winter time, 9:00 is in summer time.
        assert_eq!(named_reset("try again at 9:00 AM", 1_772_958_600, &denver), Some(1_772_982_000));
        // Codex names the date when it is not today.
        assert_eq!(named_reset("or try again at Dec 18th, 2026 9:36 AM.", 1_797_523_265, &denver), Some(1_797_611_760));
        // Older Codex said how long.
        assert_eq!(named_reset("You've hit your usage limit. Try again in 2 hours 5 minutes.", 1000, &denver), Some(1000 + 7500));
        assert_eq!(named_reset("try again in 1 day, 2 hours and 30 minutes", 0, &denver), Some(86_400 + 9000));
    }

    #[test]
    fn claude_codes_reset_times_are_read_too() {
        let zoned = |at: u64, zone: Option<&str>| if zone == Some("Europe/London") { Some(0) } else { denver(at, zone) };
        let now = 1_797_523_265;
        assert_eq!(named_reset("You've hit your limit · resets 3pm (America/Denver)", now, &zoned), Some(1_797_544_800));
        assert_eq!(named_reset("5-hour limit reached ∙ resets 3pm", now, &zoned), Some(1_797_544_800));
        assert_eq!(named_reset("Claude usage limit reached. Your limit will reset at 5pm (Europe/London).", now, &zoned), Some(1_797_526_800));
        // A weekly window names its day, and a year when it is not this one.
        assert_eq!(named_reset("Weekly limit reached ∙ resets Dec 20, 2pm", now, &zoned), Some(1_797_800_400));
        assert_eq!(named_reset("Opus weekly limit reached · resets Dec 20 at 2pm", now, &zoned), Some(1_797_800_400));
        // Seen on 30 December, 2 January is next year's.
        assert_eq!(named_reset("resets Jan 2, 9am", 1_798_657_200, &zoned), Some(1_798_905_600));
        // The oldest format gave the time itself.
        assert_eq!(named_reset("Claude AI usage limit reached|1797530000", now, &zoned), Some(1_797_530_000));
        // Nothing named, or nothing that reads as a time.
        for vague in ["You've hit your usage limit. Try again later.", "claude: the five hour limit is reached", "Reset your 5-hour limit now", "resets in a while", "the window resets 3 days from now", "Rate limit reached", "try again at 13pm", "a preset 3pm", "usage limit reached|soon"] {
            assert_eq!(named_reset(vague, now, &zoned), None, "{vague}");
        }
    }

    #[test]
    fn a_named_reset_beats_the_backoff() {
        // The sixth limit in a row: the backoff would say an hour. The
        // message names 9:36, so it is 9:37.
        let now = 1_797_523_265;
        let before = Entry { until: now, hits: 5, reason: "usage limit".into(), at: now - 3600, ..Entry::default() };
        let (entry, how) = after(Some(&before), CODEX_LIMIT, now);
        assert_eq!((entry.until, entry.hits, how, entry.why), (1_797_525_360 + 60, 6, How::Named, Why::Limit));
        // A named time holds for a day at most.
        assert_eq!(after(None, "try again in 3 days 4 hours", now).0.until, now + 24 * 3600);
        // A time just past still holds for a minute.
        assert_eq!(after(None, "try again at 9:36 AM", 1_797_525_450).0.until, 1_797_525_450 + 60);

        // Nothing named: a reading taken with the call says when the full
        // window resets, for an hour at most, as for any reading from a call.
        let full = Reading { at: now, out_until: Some(now + 1200), resets: Some(now + 1200), ..Reading::default() };
        let known = |reading, named| Known { now, named, reading, wait_for: &minutes };
        let (entry, how) = after_limit(Some(&before), "usage limit", &known(Some(&full), None));
        assert_eq!((entry.until, how), (now + 1200, How::Reading));
        let far = Reading { resets: Some(now + 5 * 3600), ..full.clone() };
        assert_eq!(after_limit(None, "usage limit", &known(Some(&far), None)).0.until, now + 3600);
        // A reading from long ago, or one with no full window, says nothing
        // about this limit: the backoff it is.
        let old = Reading { at: now - 3600, ..full.clone() };
        assert_eq!(after_limit(Some(&before), "usage limit", &known(Some(&old), None)), (Entry { until: now + 3600, hits: 6, reason: "usage limit".into(), at: now, why: Why::Limit }, How::Backoff));
        let roomy = Reading { at: now, room: true, ..Reading::default() };
        assert_eq!(after_limit(None, "usage limit", &known(Some(&roomy), None)).1, How::Backoff);
        // A name in the message wins over the reading.
        assert_eq!(after_limit(None, CODEX_LIMIT, &known(Some(&far), named_reset(CODEX_LIMIT, now, &denver))).1, How::Named);

        let named = Held { until: 1_797_525_420, how: How::Named };
        assert_eq!((named.what(), named.told(now).as_str()), ("hit a usage limit", "Set aside until 2026-12-17 16:37 UTC, the time it named"));
        assert_eq!(Held { until: now + 300, how: How::Backoff }.told(now), "Set aside for 300 s");
    }

    #[test]
    fn readings_say_whether_every_window_has_room_and_when_a_full_one_resets() {
        let roomy = serde_json::json!({"primary": {"used_percent": 98.0, "window_minutes": 300, "resets_at": 5000}, "secondary": {"used_percent": 16.0, "window_minutes": 10080}});
        let reading = read_codex(&roomy, 1000).unwrap();
        assert_eq!((reading.room, reading.resets, reading.out_until), (true, None, None));
        // The reset of the full window is kept as named, past the hour.
        let full = serde_json::json!({"primary": {"used_percent": 100.0, "window_minutes": 300, "resets_in_seconds": 7200}});
        let reading = read_codex(&full, 1000).unwrap();
        assert_eq!((reading.room, reading.resets, reading.out_until), (false, Some(8200), Some(4600)));
        // The window Codex says the limit was reached in counts as full.
        let reached = serde_json::json!({"primary": {"used_percent": 97.0, "window_minutes": 300, "resets_at": 1900}, "rate_limit_reached_type": "primary"});
        let reading = read_codex(&reached, 1000).unwrap();
        assert_eq!((reading.room, reading.resets, reading.out_until), (false, Some(1900), Some(1900)));

        let allowed = serde_json::json!({"status": "allowed", "unifiedWindows": {"five_hour": {"utilization": 0.01, "status": "allowed"}, "seven_day": {"utilization": 0.2, "status": "allowed"}}});
        assert!(read_claude(&allowed, 1000).unwrap().room);
        let rejected = serde_json::json!({"status": "rejected", "resetsAt": 2500, "rateLimitType": "five_hour"});
        let reading = read_claude(&rejected, 1000).unwrap();
        assert_eq!((reading.room, reading.resets), (false, Some(2500)));
        // One model's full window leaves no room, though it puts only that model out.
        let opus = serde_json::json!({"status": "allowed", "unifiedWindows": {"five_hour": {"utilization": 0.5, "status": "allowed"}, "seven_day_opus": {"utilization": 1.0, "resetsAt": 9000, "status": "rejected"}}});
        let reading = read_claude(&opus, 1000).unwrap();
        assert_eq!((reading.room, reading.resets, reading.out_until), (false, None, None));

        let zai = |percent: u64| serde_json::json!({"data": {"limits": [{"type": "TOKENS_LIMIT", "unit": 3, "percentage": percent, "nextResetTime": 9_000_000u64}]}});
        assert_eq!(read_zai(&zai(1), 1000).map(|reading| (reading.room, reading.resets)), Some((true, None)));
        assert_eq!(read_zai(&zai(100), 1000).map(|reading| (reading.room, reading.resets)), Some((false, Some(9000))));
    }

    #[test]
    fn a_reading_with_room_lifts_the_holds_limits_set_before_it() {
        let mut ledger = Ledger::default();
        let held = |until, at, why| Entry { until, hits: 6, reason: "usage limit".into(), at, why };
        ledger.out.insert("chatgpt/astra".into(), held(5000, 1000, Why::Limit));
        ledger.out.insert("chatgpt/sol".into(), held(5000, 1000, Why::Limit));
        // A hold set after the reading was taken is about something newer.
        ledger.out.insert("chatgpt/later".into(), held(5000, 3000, Why::Limit));
        ledger.out.insert("claude/opus".into(), held(5000, 1000, Why::Limit));
        lift(&mut ledger, "chatgpt", 2000);
        assert_eq!(ledger.holding("chatgpt", 2100), ["chatgpt/later"]);
        assert_eq!(ledger.holding("claude", 2100), ["claude/opus"]);
        // The row is still counted: another limit waits longer.
        assert_eq!(after(ledger.out.get("chatgpt/astra"), "usage limit", 2100).0.hits, 7);

        // Through the file, as a run or a refresh takes a reading.
        let home = std::env::temp_dir().join(format!("factory-ledger-lift-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        hit(&home, "chatgpt/astra", "usage limit").unwrap();
        let now = util::now_secs();
        let full = Reading { at: now, windows: vec!["5-hour window: 100% used".into()], out_until: Some(now + 600), resets: Some(now + 600), room: false };
        note(&home, "chatgpt", full).unwrap();
        assert!(load(&home).out_until("chatgpt", "chatgpt/astra", now).is_some());
        note(&home, "chatgpt", Reading { at: now, windows: vec!["5-hour window: 1% used".into()], room: true, ..Reading::default() }).unwrap();
        let known = load(&home);
        assert_eq!((known.out_until("chatgpt", "chatgpt/astra", now), known.out["chatgpt/astra"].hits), (None, 1));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn no_credit_sets_every_model_aside_until_a_good_reply() {
        assert!(no_credit(GLM_NO_CREDIT));
        assert!(no_credit("Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing to upgrade or purchase credits."));
        assert!(no_credit("You exceeded your current quota, please check your plan and billing details."));
        assert!(no_credit("stream error: 429 insufficient_quota"));
        // Codex's usage limit mentions buying credits, but it is a window.
        assert!(!no_credit(CODEX_LIMIT) && !no_credit("You've hit your usage limit. Try again later.") && !no_credit("429 Too Many Requests"));
        assert_eq!(after(None, CODEX_LIMIT, 1_797_523_265).1, How::Named);

        let now = 1_797_526_578;
        let (entry, how) = after(None, GLM_NO_CREDIT, now);
        assert_eq!((entry.until, entry.why, how), (now + NO_CREDIT_HOLDS_SECONDS, Why::NoCredit, How::NoCredit));
        let held = Held { until: entry.until, how };
        assert_eq!((held.what(), held.told(now).as_str()), ("has no credit", "Set aside until a refresh shows it works, or until 2026-12-17 22:56 UTC"));
        // Every model of the provider is out, and a reading with room does not change that.
        let mut ledger = Ledger::default();
        ledger.out.insert("glm/opus".into(), entry);
        assert_eq!(ledger.hold("glm", "glm/sonnet", now), Some((now + NO_CREDIT_HOLDS_SECONDS, Why::NoCredit)));
        assert_eq!(ledger.hold("claude", "claude/sonnet", now), None);
        lift(&mut ledger, "glm", now + 60);
        assert!(ledger.no_credit("glm", now + 60).is_some());

        // A good reply from any of its models brings it back.
        let home = std::env::temp_dir().join(format!("factory-ledger-credit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(hit(&home, "glm/opus", GLM_NO_CREDIT).unwrap().how, How::NoCredit);
        hit(&home, "glm/haiku", "usage limit").unwrap();
        let now = util::now_secs();
        assert_eq!(load(&home).hold("glm", "glm/sonnet", now).map(|(_, why)| why), Some(Why::NoCredit));
        let text = std::fs::read_to_string(file(&home)).unwrap();
        assert!(text.contains("\"why\": \"no_credit\""), "{text}");
        back(&home, "glm/sonnet").unwrap();
        let known = load(&home);
        assert_eq!((known.hold("glm", "glm/sonnet", now), known.holding("glm", now)), (None, vec!["glm/haiku".to_string()]));
        // A usage limit is written as it was before.
        let text = std::fs::read_to_string(file(&home)).unwrap();
        assert!(!text.contains("\"why\""), "{text}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_file_from_an_older_build_still_reads() {
        // Written by the engine at d64d6ac on 2026-12-17.
        let old = r#"{
  "out": {
    "chatgpt/gpt-6.3-astra": {"until": 1797526865, "hits": 6, "reason": "codex exited with Some(1): codex reported an error: You’ve hit your usage limit.", "at": 1797523265},
    "glm/opus": {"until": 1797526878, "hits": 2, "reason": "claude exited with Some(1): claude reported an error: API Error: Request rejected (429)", "at": 1797526578}
  },
  "quota": {
    "chatgpt": {"at": 1797526643, "windows": ["5-hour window: 5% used, resets 2026-12-17 21:48 UTC", "plan: plus"], "out_until": null},
    "glm": {"at": 1797055798, "windows": ["5-hour window: 0% used"], "out_until": 1797059398}
  }
}"#;
        let ledger: Ledger = serde_json::from_str(old).unwrap();
        let entry = &ledger.out["chatgpt/gpt-6.3-astra"];
        assert_eq!((entry.until, entry.hits, entry.why), (1_797_526_865, 6, Why::Limit));
        assert_eq!(ledger.hold("chatgpt", "chatgpt/gpt-6.3-astra", 1_797_526_000), Some((1_797_526_865, Why::Limit)));
        // An old reading lifts nothing and names no reset.
        assert_eq!((ledger.quota["chatgpt"].room, ledger.quota["glm"].resets), (false, None));
        let home = std::env::temp_dir().join(format!("factory-ledger-old-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(file(&home), old).unwrap();
        assert_eq!(load(&home), ledger);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn date_tells_a_zones_offset() {
        assert_eq!((parse_offset("-0700"), parse_offset("+0530"), parse_offset("0700"), parse_offset("-07")), (Some(-25_200), Some(19_800), None, None));
        if Path::new("/usr/share/zoneinfo/America/Denver").is_file() {
            // Winter and summer time.
            assert_eq!(zone_offset(1_797_523_265, Some("America/Denver")), Some(-25_200));
            assert_eq!(zone_offset(1_784_000_000, Some("America/Denver")), Some(-21_600));
            assert_eq!(zone_offset(1_797_523_265, Some("UTC")), Some(0));
            // A message read with this machine's own zone rules.
            assert_eq!(named_reset("You've hit your limit · resets 9:36am (America/Denver)", 1_797_523_265, &zone_offset), Some(1_797_525_360));
        }
        // A zone this machine does not know is its own.
        assert_eq!(zone_offset(1_797_523_265, Some("Nowhere/Atlantis")), zone_offset(1_797_523_265, None));
        assert!(zone_offset(1_797_523_265, None).is_some());
    }
}
