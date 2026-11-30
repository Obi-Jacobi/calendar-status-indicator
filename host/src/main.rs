//! Host-side server for the calendar status indicator.
//!
//! Polls one or more `.ics` calendars, works out whether you're busy, and
//! tells the Arduino which color to show over USB serial. A small HTTP API
//! lets you check the status or override it.

macro_rules! log {
    ($($arg:tt)*) => {
        eprintln!("[{}] {}", chrono::Local::now().format("%H:%M:%S"), format_args!($($arg)*))
    };
}

mod calendar;
mod device;
mod server;
mod status;

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration as StdDuration, Instant};

use anyhow::Result;
use chrono::{DateTime, Duration, Local, Utc};
use clap::{Args, Parser, Subcommand};
use serde_json::json;

use calendar::{Occurrence, ParseOptions, Source};
use server::Command;
use status::Color;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run continuously: poll calendars, drive the LED, serve the HTTP API.
    Serve(ServeArgs),
    /// Print upcoming events and the color they'd produce (no serial needed).
    Events(CalendarArgs),
    /// Set the LED to a color once and exit.
    Send {
        color: Color,
        #[command(flatten)]
        serial: SerialArgs,
    },
    /// List serial ports, to find the Arduino.
    Ports,
}

#[derive(Args)]
struct CalendarArgs {
    /// Calendar to read: an https:// or webcal:// URL, or a path to a .ics file.
    /// Repeat the flag (or comma-separate in the env var) for several calendars.
    #[arg(long = "ics", env = "CSI_ICS", value_delimiter = ',', required = true)]
    sources: Vec<Source>,

    /// Show yellow this many minutes before a meeting starts.
    #[arg(long, default_value_t = 5)]
    warn_minutes: i64,

    /// Count all-day events as busy.
    #[arg(long)]
    include_all_day: bool,
}

#[derive(Args)]
struct SerialArgs {
    /// Serial port of the Arduino (e.g. /dev/ttyACM0). Auto-detected if omitted.
    #[arg(long, env = "CSI_PORT")]
    port: Option<String>,
}

#[derive(Args)]
struct ServeArgs {
    #[command(flatten)]
    calendar: CalendarArgs,

    #[command(flatten)]
    serial: SerialArgs,

    /// Address for the HTTP API.
    #[arg(long, env = "CSI_LISTEN", default_value = "127.0.0.1:7878")]
    listen: String,

    /// How often to re-fetch calendars, in seconds.
    #[arg(long, default_value_t = 300)]
    poll_secs: u64,

    /// Don't open a serial port; just log what would be sent.
    #[arg(long)]
    dry_run: bool,
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Serve(args) => serve(args),
        Cmd::Events(args) => print_events(args),
        Cmd::Send { color, serial } => {
            let path = match serial.port {
                Some(p) => p,
                None => device::autodetect()?,
            };
            let mut port = device::open(&path)?;
            println!("{}", device::send(port.as_mut(), color)?);
            Ok(())
        }
        Cmd::Ports => {
            for p in serialport::available_ports()? {
                println!("{}\t{:?}", p.port_name, p.port_type);
            }
            Ok(())
        }
    }
}

/// How far around "now" to expand recurring events on each fetch.
fn window(now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    (now - Duration::days(1), now + Duration::days(2))
}

fn print_events(args: CalendarArgs) -> Result<()> {
    let now = Utc::now();
    let (from, to) = window(now);
    let opts = ParseOptions {
        include_all_day: args.include_all_day,
    };
    let occ = calendar::load_all(&args.sources, from, to, opts)?;

    for o in occ
        .iter()
        .filter(|o| o.end > now && o.start < now + Duration::days(1))
    {
        println!(
            "{} - {}  {}",
            o.start.with_timezone(&Local).format("%a %H:%M"),
            o.end.with_timezone(&Local).format("%H:%M"),
            o.summary
        );
    }
    let d = status::decide(&occ, now, Duration::minutes(args.warn_minutes));
    println!("\nright now: {}", d.color);
    Ok(())
}

struct Override {
    color: Color,
    until: Option<DateTime<Utc>>,
}

fn serve(args: ServeArgs) -> Result<()> {
    let opts = ParseOptions {
        include_all_day: args.calendar.include_all_day,
    };
    let warn = Duration::minutes(args.calendar.warn_minutes);
    let poll = StdDuration::from_secs(args.poll_secs);

    let (tx, rx) = mpsc::channel::<server::Request>();
    server::spawn(&args.listen, tx)?;

    let mut device = device::Device::new(args.serial.port, args.dry_run);
    let mut occurrences: Vec<Occurrence> = Vec::new();
    let mut last_sync: Option<DateTime<Utc>> = None;
    let mut last_error: Option<String> = None;
    let mut next_sync = Instant::now();
    let mut manual: Option<Override> = None;

    loop {
        // Wake at least once a second so the color flips on time.
        let request = match rx.recv_timeout(StdDuration::from_secs(1)) {
            Ok(req) => Some(req),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => anyhow::bail!("HTTP server stopped"),
        };

        let now = Utc::now();
        if let Some((cmd, _)) = &request {
            match cmd {
                Command::Status => {}
                Command::Override { color, minutes } => {
                    let until = minutes.map(|m| now + Duration::minutes(m));
                    log!(
                        "override -> {color}{}",
                        until.map_or(String::new(), |u| format!(
                            " until {}",
                            u.with_timezone(&Local).format("%H:%M")
                        ))
                    );
                    manual = Some(Override {
                        color: *color,
                        until,
                    });
                }
                Command::Auto => {
                    log!("override cleared");
                    manual = None;
                }
                Command::Refresh => next_sync = Instant::now(),
            }
        }

        if Instant::now() >= next_sync {
            let (from, to) = window(now);
            match calendar::load_all(&args.calendar.sources, from, to, opts) {
                Ok(occ) => {
                    log!("synced {} events", occ.len());
                    occurrences = occ;
                    last_sync = Some(now);
                    last_error = None;
                }
                // Keep using the last good copy if a fetch fails.
                Err(e) => {
                    log!("calendar sync failed: {e:#}");
                    last_error = Some(format!("{e:#}"));
                }
            }
            next_sync = Instant::now() + poll;
        }

        if manual
            .as_ref()
            .is_some_and(|m| m.until.is_some_and(|u| now >= u))
        {
            log!("override expired");
            manual = None;
        }

        let decision = status::decide(&occurrences, now, warn);
        let color = manual.as_ref().map_or(decision.color, |m| m.color);
        device.ensure(color);

        if let Some((_, reply)) = request {
            let _ = reply.send(json!({
                "color": color,
                "mode": if manual.is_some() { "override" } else { "calendar" },
                "override_until": manual.as_ref().and_then(|m| m.until),
                "calendar_color": decision.color,
                "current_event": decision.current,
                "next_event": decision.next,
                "device": device.describe(),
                "last_sync": last_sync,
                "last_sync_error": last_error,
            }));
        }
    }
}
