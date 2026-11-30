//! Fetching `.ics` calendars and expanding them into concrete occurrences.

use std::collections::HashSet;
use std::path::PathBuf;
use std::str::FromStr;

use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, Local, NaiveTime, TimeZone, Utc};
use icalendar::{Calendar, CalendarDateTime, Component, DatePerhapsTime, EventStatus};
use serde::Serialize;

/// Where to read a calendar from.
#[derive(Debug, Clone)]
pub enum Source {
    /// An `http(s)://` or `webcal://` URL, e.g. Google Calendar's
    /// "Secret address in iCal format" or an Outlook published calendar.
    Url(String),
    /// A local `.ics` file (handy for testing).
    File(PathBuf),
}

impl FromStr for Source {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(rest) = s.strip_prefix("webcal://") {
            Ok(Source::Url(format!("https://{rest}")))
        } else if s.starts_with("http://") || s.starts_with("https://") {
            Ok(Source::Url(s.to_string()))
        } else {
            Ok(Source::File(PathBuf::from(s)))
        }
    }
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // Calendar URLs usually embed a secret token, so don't log the whole thing.
            Source::Url(url) => {
                let host = url.split('/').nth(2).unwrap_or("?");
                write!(f, "https://{host}/…")
            }
            Source::File(path) => write!(f, "{}", path.display()),
        }
    }
}

/// One concrete instance of an event (recurring events produce many).
#[derive(Debug, Clone, Serialize)]
pub struct Occurrence {
    pub summary: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy)]
pub struct ParseOptions {
    /// Treat all-day events as busy. Off by default, since things like
    /// "Out of office" or birthdays would otherwise keep the light red all day.
    pub include_all_day: bool,
}

/// Download (or read) the raw ICS text.
pub fn fetch(source: &Source) -> Result<String> {
    match source {
        Source::Url(url) => ureq::get(url)
            .call()
            .with_context(|| format!("fetching {source}"))?
            .body_mut()
            .with_config()
            .limit(50 * 1024 * 1024)
            .read_to_string()
            .with_context(|| format!("reading body of {source}")),
        Source::File(path) => {
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
        }
    }
}

/// Fetch every source and expand all events overlapping `[from, to)`.
pub fn load_all(
    sources: &[Source],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    opts: ParseOptions,
) -> Result<Vec<Occurrence>> {
    let mut all = Vec::new();
    for source in sources {
        let ics = fetch(source)?;
        let mut occ = expand(&ics, from, to, opts).with_context(|| format!("parsing {source}"))?;
        all.append(&mut occ);
    }
    all.sort_by_key(|o| o.start);
    Ok(all)
}

/// Parse ICS text and expand all events (including recurring ones) that
/// overlap `[from, to)`.
pub fn expand(
    ics: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    opts: ParseOptions,
) -> Result<Vec<Occurrence>> {
    let calendar: Calendar = ics.parse().map_err(|e| anyhow!("invalid ICS: {e}"))?;

    // A modified instance of a recurring meeting (moved, renamed, cancelled…)
    // shows up as a separate VEVENT with the same UID and a RECURRENCE-ID
    // pointing at the original slot. Remember those so we skip the original.
    let overridden: HashSet<(String, DateTime<Utc>)> = calendar
        .events()
        .filter_map(|e| Some((e.get_uid()?.to_string(), to_utc(&e.get_recurrence_id()?)?)))
        .collect();

    let mut out = Vec::new();
    for event in calendar.calendar_events() {
        if event.get_status() == Some(EventStatus::Cancelled)
            || event.property_value("TRANSP") == Some("TRANSPARENT")
        {
            continue;
        }
        let Some(start) = event.get_start() else {
            continue;
        };
        if matches!(start, DatePerhapsTime::Date(_)) && !opts.include_all_day {
            continue;
        }
        let Some(start_utc) = to_utc(&start) else {
            eprintln!(
                "warning: skipping {:?}: couldn't resolve its start time/timezone",
                event.get_summary().unwrap_or("(untitled)")
            );
            continue;
        };
        let end_utc = event
            .get_end()
            .as_ref()
            .and_then(to_utc)
            .unwrap_or(start_utc);
        let duration = end_utc - start_utc;
        let summary = event.get_summary().unwrap_or("(untitled)").to_string();
        let uid = event.get_uid().unwrap_or_default().to_string();
        let is_master = event.get_recurrence_id().is_none();

        let starts: Vec<DateTime<Utc>> = match event.get_recurrence() {
            Ok(set) => set
                .after((from - duration).with_timezone(&rrule::Tz::UTC))
                .before(to.with_timezone(&rrule::Tz::UTC))
                .all(1000)
                .dates
                .into_iter()
                .map(|d| d.with_timezone(&Utc))
                .collect(),
            Err(e) if event.property_value("RRULE").is_some() => {
                eprintln!("warning: skipping recurring event {summary:?}: {e}");
                continue;
            }
            // Not recurring; just use DTSTART.
            Err(_) => vec![start_utc],
        };

        for s in starts {
            if is_master && overridden.contains(&(uid.clone(), s)) {
                continue;
            }
            let e = s + duration;
            if e > from && s < to {
                out.push(Occurrence {
                    summary: summary.clone(),
                    start: s,
                    end: e,
                });
            }
        }
    }
    out.sort_by_key(|o| o.start);
    Ok(out)
}

/// Resolve an ICS date/time to UTC. Floating times and all-day dates are
/// interpreted in this machine's local timezone.
fn to_utc(dt: &DatePerhapsTime) -> Option<DateTime<Utc>> {
    match dt {
        DatePerhapsTime::DateTime(CalendarDateTime::Floating(naive)) => Local
            .from_local_datetime(naive)
            .earliest()
            .map(|d| d.with_timezone(&Utc)),
        DatePerhapsTime::DateTime(cdt) => cdt.try_into_utc(),
        DatePerhapsTime::Date(date) => Local
            .from_local_datetime(&date.and_time(NaiveTime::MIN))
            .earliest()
            .map(|d| d.with_timezone(&Utc)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    const ICS: &str = "BEGIN:VCALENDAR\r
VERSION:2.0\r
PRODID:test\r
BEGIN:VEVENT\r
UID:standup\r
SUMMARY:Standup\r
DTSTART:20261130T150000Z\r
DTEND:20261130T151500Z\r
RRULE:FREQ=DAILY;COUNT=5\r
EXDATE:20261202T150000Z\r
END:VEVENT\r
BEGIN:VEVENT\r
UID:standup\r
SUMMARY:Standup (moved)\r
RECURRENCE-ID:20261201T150000Z\r
DTSTART:20261201T170000Z\r
DTEND:20261201T171500Z\r
END:VEVENT\r
BEGIN:VEVENT\r
UID:lunch\r
SUMMARY:Lunch\r
TRANSP:TRANSPARENT\r
DTSTART:20261130T170000Z\r
DTEND:20261130T180000Z\r
END:VEVENT\r
BEGIN:VEVENT\r
UID:holiday\r
SUMMARY:Holiday\r
DTSTART;VALUE=DATE:20261201\r
DTEND;VALUE=DATE:20261202\r
END:VEVENT\r
END:VCALENDAR\r
";

    #[test]
    fn expands_recurrence_with_exdate_and_override() {
        let from = "2026-11-30T00:00:00Z".parse().unwrap();
        let to = from + Duration::days(7);
        let occ = expand(
            ICS,
            from,
            to,
            ParseOptions {
                include_all_day: false,
            },
        )
        .unwrap();
        let got: Vec<_> = occ
            .iter()
            .map(|o| (o.summary.as_str(), o.start.to_rfc3339()))
            .collect();
        assert_eq!(
            got,
            [
                ("Standup", "2026-11-30T15:00:00+00:00".to_string()),
                ("Standup (moved)", "2026-12-01T17:00:00+00:00".to_string()),
                // 12-02 is EXDATE'd
                ("Standup", "2026-12-03T15:00:00+00:00".to_string()),
                ("Standup", "2026-12-04T15:00:00+00:00".to_string()),
            ]
        );
    }
}
