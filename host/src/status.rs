//! Turning a list of calendar occurrences into an LED color.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;

use crate::calendar::Occurrence;

/// The colors the firmware understands. Each maps to a single command byte
/// (see `firmware/src/main.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Color {
    Red,
    Yellow,
    Green,
}

impl Color {
    /// The byte sent over serial to select this color.
    pub fn command_byte(self) -> u8 {
        match self {
            Color::Red => b'r',
            Color::Yellow => b'y',
            Color::Green => b'g',
        }
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Color::Red => "red",
            Color::Yellow => "yellow",
            Color::Green => "green",
        })
    }
}

impl FromStr for Color {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "red" | "r" | "busy" => Ok(Color::Red),
            "yellow" | "y" | "soon" => Ok(Color::Yellow),
            "green" | "g" | "free" => Ok(Color::Green),
            other => Err(format!(
                "unknown color {other:?} (expected red, yellow or green)"
            )),
        }
    }
}

/// What the calendar says right now.
#[derive(Debug, Clone)]
pub struct Decision {
    pub color: Color,
    /// The meeting you're in, if any.
    pub current: Option<Occurrence>,
    /// The next meeting that hasn't started yet, if any.
    pub next: Option<Occurrence>,
}

/// Red while any event is in progress, yellow when one starts within `warn`,
/// green otherwise.
pub fn decide(occurrences: &[Occurrence], now: DateTime<Utc>, warn: Duration) -> Decision {
    let current = occurrences
        .iter()
        .filter(|o| o.start <= now && now < o.end)
        // If you're double-booked, report the one that ends last.
        .max_by_key(|o| o.end)
        .cloned();
    let next = occurrences
        .iter()
        .filter(|o| o.start > now)
        .min_by_key(|o| o.start)
        .cloned();

    let color = if current.is_some() {
        Color::Red
    } else if next.as_ref().is_some_and(|n| n.start - now <= warn) {
        Color::Yellow
    } else {
        Color::Green
    };

    Decision {
        color,
        current,
        next,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn occ(start_min: i64, end_min: i64) -> Occurrence {
        let base = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
        Occurrence {
            summary: "x".into(),
            start: base + Duration::minutes(start_min),
            end: base + Duration::minutes(end_min),
        }
    }

    fn at(min: i64) -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap() + Duration::minutes(min)
    }

    #[test]
    fn colors() {
        let events = [occ(10, 40)];
        let warn = Duration::minutes(5);
        assert_eq!(decide(&events, at(0), warn).color, Color::Green);
        assert_eq!(decide(&events, at(6), warn).color, Color::Yellow);
        assert_eq!(decide(&events, at(10), warn).color, Color::Red);
        assert_eq!(decide(&events, at(39), warn).color, Color::Red);
        assert_eq!(decide(&events, at(40), warn).color, Color::Green);
    }

    #[test]
    fn busy_beats_upcoming() {
        let events = [occ(0, 30), occ(31, 60)];
        assert_eq!(
            decide(&events, at(29), Duration::minutes(5)).color,
            Color::Red
        );
    }
}
