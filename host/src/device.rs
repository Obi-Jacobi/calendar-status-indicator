//! Talking to the Arduino over USB serial.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serialport::{SerialPort, SerialPortType};

use crate::status::Color;

/// Must match `default_serial!(dp, pins, 57600)` in the firmware.
pub const BAUD: u32 = 57600;

/// USB vendor IDs commonly used by Uno boards and clones.
const ARDUINO_VIDS: &[u16] = &[
    0x2341, // Arduino
    0x2A03, // Arduino (arduino.org)
    0x1A86, // QinHeng CH340 (most clones)
    0x0403, // FTDI
];

/// Find a likely Arduino port when the user didn't pass `--port`.
pub fn autodetect() -> Result<String> {
    let ports = serialport::available_ports().context("listing serial ports")?;
    let usb: Vec<_> = ports
        .into_iter()
        .filter_map(|p| match &p.port_type {
            SerialPortType::UsbPort(info) => Some((p.port_name.clone(), info.vid)),
            _ => None,
        })
        .collect();
    usb.iter()
        .find(|(_, vid)| ARDUINO_VIDS.contains(vid))
        .or(usb.first())
        .map(|(name, _)| name.clone())
        .context("no USB serial device found; is the Arduino plugged in? (or pass --port)")
}

/// Open the port and wait until the firmware is ready for commands.
///
/// On the Uno, a rising DTR edge resets the board (that's how avrdude gets
/// into the bootloader). Linux raises DTR when the port is opened and, by
/// default, drops it again on close (`HUPCL`), so every open would reboot the
/// board. We clear `HUPCL` so DTR stays up after we close: only the first open
/// after plugging in resets the board.
pub fn open(path: &str) -> Result<Box<dyn SerialPort>> {
    let builder = serialport::new(path, BAUD).timeout(Duration::from_millis(100));

    #[cfg(unix)]
    let mut port: Box<dyn SerialPort> = {
        let port = builder
            .open_native()
            .with_context(|| format!("opening {path}"))?;
        if let Err(e) = disable_hupcl(&port) {
            log!(
                "warning: couldn't clear HUPCL on {path} ({e}); the board will reset on every open"
            );
        }
        Box::new(port)
    };
    #[cfg(not(unix))]
    let mut port = builder.open().with_context(|| format!("opening {path}"))?;

    wait_until_ready(port.as_mut());
    Ok(port)
}

/// Clear `HUPCL` on the tty so closing the port doesn't drop DTR.
/// Equivalent to `stty -F <path> -hupcl`.
#[cfg(unix)]
fn disable_hupcl(port: &serialport::TTYPort) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;

    let fd = port.as_raw_fd();
    // SAFETY: `fd` is an open tty owned by `port` for the duration of this
    // call, and `termios` is a plain C struct that tcgetattr fully initializes.
    unsafe {
        let mut termios: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut termios) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        termios.c_cflag &= !libc::HUPCL;
        if libc::tcsetattr(fd, libc::TCSANOW, &termios) != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Probe the firmware until it answers.
///
/// We don't know whether opening reset the board (it does on the first open
/// after plugging in, not after that), so instead of always sleeping we send
/// a byte the firmware doesn't recognise: a running firmware answers
/// immediately with "received other byte". While the bootloader is still
/// running, stray bytes just make it hand over to the firmware sooner.
fn wait_until_ready(port: &mut dyn SerialPort) {
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut seen = String::new();
    while Instant::now() < deadline {
        let _ = port.write_all(b"?");
        let _ = port.flush();
        let probe_end = Instant::now() + Duration::from_millis(250);
        while Instant::now() < probe_end {
            seen.push_str(&read_available(port));
            if seen.contains("received other byte") || seen.contains("booted") {
                // Let any trailing output arrive so `send` can discard it.
                std::thread::sleep(Duration::from_millis(20));
                read_available(port);
                return;
            }
        }
    }
    // No answer; carry on and let `send` report whether it got a reply.
}

/// Send one color and return whatever the firmware echoed back.
pub fn send(port: &mut dyn SerialPort, color: Color) -> Result<String> {
    read_available(port); // drop stale output
    port.write_all(&[color.command_byte()])?;
    port.flush()?;
    // The firmware replies e.g. "Setting red!"; wait briefly for it.
    let deadline = Instant::now() + Duration::from_millis(300);
    let mut reply = String::new();
    while Instant::now() < deadline && !reply.contains('\n') {
        reply.push_str(&read_available(port));
    }
    if reply.is_empty() {
        return Ok("no reply".into());
    }
    Ok(reply.trim().to_string())
}

fn read_available(port: &mut dyn SerialPort) -> String {
    let mut buf = [0u8; 256];
    match port.read(&mut buf) {
        Ok(n) => String::from_utf8_lossy(&buf[..n]).into_owned(),
        Err(_) => String::new(), // timeouts are expected
    }
}

/// A connection that reopens itself when the board is unplugged and
/// re-sends the current color after reconnecting.
pub struct Device {
    path: Option<String>,
    port: Option<Box<dyn SerialPort>>,
    connected_to: Option<String>,
    last_sent: Option<Color>,
    last_attempt: Option<Instant>,
    dry_run: bool,
}

impl Device {
    pub fn new(path: Option<String>, dry_run: bool) -> Self {
        Self {
            path,
            port: None,
            connected_to: None,
            last_sent: None,
            last_attempt: None,
            dry_run,
        }
    }

    /// Make sure the LED shows `color`. Cheap to call every tick: it only
    /// writes when the color changed or after a reconnect.
    pub fn ensure(&mut self, color: Color) {
        if self.last_sent == Some(color) {
            return;
        }
        if self.dry_run {
            log!("[dry-run] would send {color}");
            self.last_sent = Some(color);
            return;
        }
        if self.port.is_none() && !self.try_connect() {
            return;
        }
        let port = self.port.as_mut().unwrap();
        match send(port.as_mut(), color) {
            Ok(reply) => {
                log!("LED -> {color} ({reply})");
                self.last_sent = Some(color);
            }
            Err(e) => {
                log!("lost connection to Arduino: {e:#}");
                self.port = None;
                self.connected_to = None;
                self.last_sent = None;
            }
        }
    }

    fn try_connect(&mut self) -> bool {
        // Don't hammer a missing device every tick.
        if self
            .last_attempt
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
        {
            return false;
        }
        self.last_attempt = Some(Instant::now());
        let result = match &self.path {
            Some(p) => Ok(p.clone()),
            None => autodetect(),
        }
        .and_then(|path| Ok((open(&path)?, path)));
        match result {
            Ok((port, path)) => {
                log!("connected to {path}");
                self.port = Some(port);
                self.connected_to = Some(path);
                true
            }
            Err(e) => {
                log!("can't connect: {e:#}");
                false
            }
        }
    }

    pub fn describe(&self) -> String {
        match (&self.connected_to, self.dry_run) {
            (_, true) => "dry-run".into(),
            (Some(p), _) => format!("connected ({p})"),
            (None, _) => "disconnected".into(),
        }
    }
}
