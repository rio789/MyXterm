//! Extended Clipboard negotiation and the local offer for a single VNC connection.
use std::time::{Duration, Instant};

use jettyterm_rfb::clipboard::{
    self, ACTION_CAPS, ACTION_NOTIFY, ACTION_PEEK, ACTION_PROVIDE, ACTION_REQUEST, Message,
};
use jettyterm_vnc::input::keysym;
use jettyterm_vnc::proto::Event;

use crate::{Out, Sess};

const PASTE_WINDOW: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct Clipboard {
    peer: Option<u32>,
    local: Option<String>,
    paste_started: Option<Instant>,
}

impl Clipboard {
    fn peer_accepts(&self, actions: u32) -> bool {
        self.peer.is_some_and(|peer| peer & actions == actions)
    }

    pub(crate) fn clear_local(&mut self) {
        self.local = None;
        self.cancel_paste();
    }

    pub(crate) fn cancel_paste(&mut self) {
        self.paste_started = None;
    }
}

impl Sess {
    fn send_clipboard(&mut self, message: Message) {
        if let Some(frame) = clipboard::encode(&message) {
            self.push(&frame);
        }
    }

    pub(crate) fn offer_clipboard(&mut self, text: String, paste: bool) {
        if self.clipboard.peer_accepts(ACTION_NOTIFY | ACTION_PROVIDE) {
            self.clipboard.local = Some(text);
            self.clipboard.paste_started = paste.then(Instant::now);
            self.send_clipboard(Message::Notify { text: true });
        }
    }

    pub(crate) fn server_clipboard(&mut self, message: Message, visible: bool, out: &mut Out) {
        match message {
            Message::Caps {
                actions,
                text_limit,
            } => {
                let first = self.clipboard.peer.is_none();
                self.clipboard.peer = Some(if text_limit.is_some() { actions } else { 0 });
                if first {
                    self.send_clipboard(Message::Caps {
                        actions: ACTION_CAPS
                            | ACTION_NOTIFY
                            | ACTION_REQUEST
                            | ACTION_PEEK
                            | ACTION_PROVIDE,
                        // Fetch on demand instead of accepting unsolicited sends.
                        text_limit: Some(0),
                    });
                    if self.clipboard.peer_accepts(ACTION_PEEK) {
                        self.send_clipboard(Message::Peek);
                    }
                }
                out.event(&Event::ClipboardUtf8 {
                    send: self.apple_clipboard_send
                        || self.clipboard.peer_accepts(ACTION_NOTIFY | ACTION_PROVIDE),
                });
            }
            Message::Notify { text } => {
                self.clipboard.clear_local();
                out.event(&Event::RemoteUtf8(None));
                if text && self.clipboard.peer_accepts(ACTION_REQUEST) {
                    self.send_clipboard(Message::Request { text: true });
                }
            }
            Message::Provide(text) if self.clipboard.peer.is_some() => {
                out.event(&Event::RemoteUtf8(text));
            }
            Message::Request { text: true }
                if visible && self.clipboard.peer_accepts(ACTION_PROVIDE) =>
            {
                if let Some(text) = self.clipboard.local.clone() {
                    self.send_clipboard(Message::Provide(Some(text)));
                    if self
                        .clipboard
                        .paste_started
                        .take()
                        .is_some_and(|at| at.elapsed() <= PASTE_WINDOW)
                    {
                        self.flush_move();
                        for (key, down) in [
                            (keysym::CONTROL_L, true),
                            (u32::from(b'v'), true),
                            (u32::from(b'v'), false),
                            (keysym::CONTROL_L, false),
                        ] {
                            self.push(&jettyterm_rfb::messages::key_event(down, key));
                        }
                    }
                }
            }
            Message::Peek if self.clipboard.peer_accepts(ACTION_NOTIFY) => {
                self.send_clipboard(Message::Notify {
                    text: visible && self.clipboard.local.is_some(),
                });
            }
            _ => {}
        }
    }
}
