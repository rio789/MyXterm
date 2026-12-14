//! Glue between saved sessions and the non-PTY terminal backends (SER-001, PROTO-001): builds the
//! [`StreamSpec`] a serial or telnet tab runs on. Connecting happens on the terminal session's own I/O thread,
//! never on the UI thread.

use jettyterm_sessions::{Flow, Parity, SerialOptions};
use jettyterm_terminal::{Size, Stream, StreamControl, StreamSpec};
use std::sync::Arc;
use std::time::Duration;

/// The serial crate's line settings for a saved session's options.
pub fn line_settings(o: &SerialOptions) -> jettyterm_serial::LineSettings {
    jettyterm_serial::LineSettings {
        baud: o.baud,
        data_bits: o.data_bits,
        parity: match o.parity {
            Parity::None => jettyterm_serial::Parity::None,
            Parity::Odd => jettyterm_serial::Parity::Odd,
            Parity::Even => jettyterm_serial::Parity::Even,
        },
        stop_bits: o.stop_bits,
        flow: match o.flow {
            Flow::None => jettyterm_serial::FlowControl::None,
            Flow::RtsCts => jettyterm_serial::FlowControl::RtsCts,
            Flow::XonXoff => jettyterm_serial::FlowControl::XonXoff,
        },
    }
}

/// The reverse mapping, for applying a vendor preset in the editor.
pub fn from_line_settings(port: String, s: &jettyterm_serial::LineSettings) -> SerialOptions {
    SerialOptions {
        port,
        baud: s.baud,
        data_bits: s.data_bits,
        parity: match s.parity {
            jettyterm_serial::Parity::None => Parity::None,
            jettyterm_serial::Parity::Odd => Parity::Odd,
            jettyterm_serial::Parity::Even => Parity::Even,
        },
        stop_bits: s.stop_bits,
        flow: match s.flow {
            jettyterm_serial::FlowControl::None => Flow::None,
            jettyterm_serial::FlowControl::RtsCts => Flow::RtsCts,
            jettyterm_serial::FlowControl::XonXoff => Flow::XonXoff,
        },
        break_ms: None,
    }
}

/// BREAK length for a session (default 250 ms, capped by the serial crate).
pub fn break_duration(o: &SerialOptions) -> Duration {
    o.break_ms
        .map(|ms| Duration::from_millis(u64::from(ms)))
        .unwrap_or(jettyterm_serial::DEFAULT_BREAK)
        .min(jettyterm_serial::MAX_BREAK)
}

struct SerialCtl(jettyterm_serial::Control);

impl StreamControl for SerialCtl {
    fn send_break(&self, duration: Duration) -> std::io::Result<()> {
        self.0.send_break(duration)
    }
    fn close(&self) {
        self.0.close()
    }
}

pub fn serial_spec(o: &SerialOptions) -> StreamSpec {
    let path = o.port.clone();
    let settings = line_settings(o);
    StreamSpec {
        connecting: Some(format!("Opening {path} at {}…", settings.summary())),
        connect: Box::new(move || {
            let conn = jettyterm_serial::open(&path, &settings)?;
            Ok(Stream {
                banner: Some(format!(
                    "Opened {} at {}. Press Enter if the device shows no prompt.",
                    conn.path,
                    settings.summary()
                )),
                reader: Box::new(conn.reader),
                writer: Box::new(conn.writer),
                control: Arc::new(SerialCtl(conn.control)),
            })
        }),
    }
}

struct TelnetCtl(jettyterm_telnet::Control);

impl StreamControl for TelnetCtl {
    fn resize(&self, size: Size) {
        // A failed NAWS write means the socket is gone; the reader reports the disconnect.
        let _ = self.0.resize(size.cols, size.rows);
    }
    fn set_read_timeout(&self, timeout: Option<Duration>) {
        let _ = self.0.set_read_timeout(timeout);
    }
    fn close(&self) {
        self.0.close()
    }
}

pub fn telnet_spec(host: &str, port: u16, size: (u16, u16)) -> StreamSpec {
    let mut cfg = jettyterm_telnet::Config::new(host.trim(), port);
    (cfg.cols, cfg.rows) = size;
    StreamSpec {
        connecting: Some(format!("Connecting to {}:{port} (telnet)…", cfg.host)),
        connect: Box::new(move || {
            let conn = jettyterm_telnet::connect(&cfg)?;
            Ok(Stream {
                banner: Some(format!(
                    "Connected to {}. Telnet is unencrypted: everything you type, passwords included, is sent in clear text.",
                    conn.peer
                )),
                reader: Box::new(conn.reader),
                writer: Box::new(conn.writer),
                control: Arc::new(TelnetCtl(conn.control)),
            })
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_options_map_to_line_settings_and_back() {
        let o = SerialOptions {
            port: "COM3".into(),
            baud: 115_200,
            data_bits: 7,
            parity: Parity::Even,
            stop_bits: 2,
            flow: Flow::RtsCts,
            break_ms: None,
        };
        let s = line_settings(&o);
        assert_eq!(s.summary(), "115200 7E2 RTS/CTS");
        assert_eq!(
            s.summary(),
            o.summary(),
            "both crates describe it the same way"
        );
        assert_eq!(from_line_settings("COM3".into(), &s), o);
        let x = SerialOptions {
            flow: Flow::XonXoff,
            parity: Parity::Odd,
            ..SerialOptions::default()
        };
        assert_eq!(line_settings(&x).summary(), "9600 8O1 XON/XOFF");
        assert_eq!(
            line_settings(&SerialOptions::default()),
            jettyterm_serial::LineSettings::default()
        );
    }

    #[test]
    fn break_length_defaults_and_is_capped() {
        let mut o = SerialOptions::default();
        assert_eq!(break_duration(&o), Duration::from_millis(250));
        o.break_ms = Some(600_000);
        assert_eq!(break_duration(&o), jettyterm_serial::MAX_BREAK);
    }
}
