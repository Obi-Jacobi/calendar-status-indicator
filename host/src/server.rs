//! A tiny HTTP API for checking and overriding the status.
//!
//! The HTTP thread doesn't touch any state itself: it forwards each request
//! to the main loop over a channel and waits for the reply.

use std::sync::mpsc::{self, Sender};

use tiny_http::{Header, Method, Response, Server};

use crate::status::Color;

pub enum Command {
    Status,
    /// Force a color, optionally for a limited number of minutes.
    Override {
        color: Color,
        minutes: Option<i64>,
    },
    /// Go back to following the calendar.
    Auto,
    /// Re-fetch calendars now instead of waiting for the next poll.
    Refresh,
}

/// A request plus the channel to send the JSON reply on.
pub type Request = (Command, Sender<serde_json::Value>);

const HELP: &str = "\
calendar-status-host

GET  /status                  current color, meeting, and device state
POST /color/<red|yellow|green>[?minutes=N]
                              override the calendar (forever, or for N minutes)
POST /auto                    clear the override and follow the calendar again
POST /refresh                 re-fetch calendars now
";

pub fn spawn(addr: &str, tx: Sender<Request>) -> anyhow::Result<()> {
    let server = Server::http(addr).map_err(|e| anyhow::anyhow!("binding {addr}: {e}"))?;
    log!("listening on http://{addr}");
    std::thread::spawn(move || {
        for req in server.incoming_requests() {
            let (status, body) = handle(req.method(), req.url(), &tx);
            let json = Header::from_bytes("Content-Type", "application/json").unwrap();
            let resp = match body {
                Body::Json(v) => Response::from_string(v.to_string() + "\n").with_header(json),
                Body::Text(t) => Response::from_string(t),
            };
            let _ = req.respond(resp.with_status_code(status));
        }
    });
    Ok(())
}

enum Body {
    Json(serde_json::Value),
    Text(String),
}

fn handle(method: &Method, url: &str, tx: &Sender<Request>) -> (u16, Body) {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();

    let cmd = match (method, segments.as_slice()) {
        (Method::Get, [""]) => return (200, Body::Text(HELP.into())),
        (Method::Get, ["status"]) => Command::Status,
        (Method::Post, ["auto"]) => Command::Auto,
        (Method::Post, ["refresh"]) => Command::Refresh,
        (Method::Post, ["color", c]) => {
            let color = match c.parse() {
                Ok(c) => c,
                Err(e) => return (400, Body::Text(e + "\n")),
            };
            let minutes = query
                .split('&')
                .find_map(|kv| kv.strip_prefix("minutes="))
                .map(|m| m.parse::<i64>());
            match minutes {
                Some(Err(_)) => return (400, Body::Text("minutes must be an integer\n".into())),
                Some(Ok(m)) => Command::Override {
                    color,
                    minutes: Some(m),
                },
                None => Command::Override {
                    color,
                    minutes: None,
                },
            }
        }
        _ => return (404, Body::Text(HELP.into())),
    };

    let (reply_tx, reply_rx) = mpsc::channel();
    if tx.send((cmd, reply_tx)).is_err() {
        return (503, Body::Text("main loop is gone\n".into()));
    }
    match reply_rx.recv() {
        Ok(v) => (200, Body::Json(v)),
        Err(_) => (500, Body::Text("no reply from main loop\n".into())),
    }
}
