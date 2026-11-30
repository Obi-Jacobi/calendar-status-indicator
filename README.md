calendar-status-indicator
==========

An RGB status LED driven by an _Arduino Uno_, controlled from your computer over USB.

## Layout

| Crate | Runs on | Purpose |
|---|---|---|
| [`firmware/`](firmware) | Arduino Uno (AVR, nightly) | Drives the RGB LED via PWM on D3/D5/D6 |
| [`host/`](host) | Your computer (stable) | Server that tells the Arduino which color to show |

The two crates are deliberately **not** a Cargo workspace: the firmware's
`.cargo/config.toml` and `rust-toolchain.toml` force an AVR target and a nightly
toolchain, and they live inside `firmware/` so they don't affect `host/`.
Run cargo commands from inside each crate's directory.

## Firmware

1. Install prerequisites as described in the [`avr-hal` README] (`avr-gcc`, `avr-libc`, `avrdude`, [`ravedude`]).

2. `cd firmware && cargo build` to build the firmware.

3. `cd firmware && cargo run` to flash the firmware to a connected board.  If `ravedude`
   fails to detect your board, check its documentation at
   <https://crates.io/crates/ravedude>.

4. `ravedude` will open a console session after flashing where you can interact
   with the UART console of your board.

## Host

The host polls one or more `.ics` calendars and drives the LED:

| Color | Meaning |
|---|---|
| red | an event is in progress |
| yellow | an event starts within `--warn-minutes` (default 5) |
| green | free |

Free/"transparent" events, cancelled events, and all-day events (unless
`--include-all-day`) are ignored. Recurring events, EXDATEs, and moved instances
are handled.

For Google Calendar, use *Settings → your calendar → Secret address in iCal
format*. Outlook/Office 365: *Settings → Calendar → Shared calendars → Publish
a calendar* and use the ICS link. Treat these URLs like passwords; passing them
through the `CSI_ICS` env var keeps them out of your shell history.

    cd host

    # Check that your calendar parses, without touching the Arduino
    cargo run -- events --ics "https://calendar.google.com/calendar/ical/…/basic.ics"

    # Run the server (serial port is auto-detected; override with --port)
    export CSI_ICS="https://…/basic.ics,https://…/other.ics"
    cargo run -- serve            # add --dry-run to test without a board

    # One-shot commands
    cargo run -- send red
    cargo run -- ports

While `serve` is running, an HTTP API listens on `127.0.0.1:7878`:

    curl localhost:7878/status                          # JSON: color, current/next event, device
    curl -X POST 'localhost:7878/color/red?minutes=30'  # override for 30 min (omit for indefinitely)
    curl -X POST localhost:7878/auto                    # back to following the calendar
    curl -X POST localhost:7878/refresh                 # re-fetch calendars now

Note that opening the serial port resets the Uno, so the server keeps the
port open and waits for the firmware's `booted` message before sending.

[`avr-hal` README]: https://github.com/Rahix/avr-hal#readme
[`ravedude`]: https://crates.io/crates/ravedude

## License
Licensed under either of

 - Apache License, Version 2.0
   ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
 - MIT license
   ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

## Contribution
Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall
be dual licensed as above, without any additional terms or conditions.
