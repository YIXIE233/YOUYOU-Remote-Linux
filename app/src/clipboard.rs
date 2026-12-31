//! Plain text only. The stream owns this state, including any deferred SDL write.
const MAX_TEXT: usize = 30 * 1024;

#[derive(PartialEq)]
enum Source {
    Local,
    Remote,
}

struct Transfer {
    text: String,
    ack_id: u64,
    plain: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Focus {
    #[default]
    Active,
    Lost,
    Switching,
}

#[derive(Default)]
pub struct Clipboard {
    enabled: bool,
    pub focus: Focus,
    generation: u64,
    baseline: bool,
    read_on_ready: bool,
    last: Option<(Source, String)>,
    fresh: bool,
    pending: Option<Transfer>,
}

fn valid(text: &str) -> bool {
    text.len() <= MAX_TEXT && !text.contains('\0')
}

impl Clipboard {
    fn new(setting: Option<&str>) -> Self {
        Self { enabled: setting != Some("0"), ..Self::default() }
    }

    fn session(&mut self, generation: u64) {
        if self.generation != generation {
            *self = Self { enabled: self.enabled, focus: self.focus, generation, baseline: true, ..Self::default() };
        }
    }

    pub fn switching_window(&mut self) {
        if self.focus == Focus::Active {
            self.focus = Focus::Switching;
        }
    }

    pub fn after_pump(&mut self, focused: impl FnOnce() -> bool) {
        // A fullscreen change can keep focus without generating FocusGained.
        if self.focus == Focus::Switching && focused() {
            self.focus = Focus::Active;
            self.read_on_ready = true;
        }
    }

    fn should_read(&mut self, event: bool, ready: bool) -> bool {
        if !self.baseline && !event && !self.read_on_ready {
            return false;
        }
        self.read_on_ready = !self.baseline && !ready;
        !self.read_on_ready
    }

    fn local(&mut self, text: &str) -> bool {
        if !self.enabled || self.generation == 0 {
            return false;
        }
        let baseline = std::mem::take(&mut self.baseline);
        if text.is_empty() || !valid(text) {
            self.last = None;
            self.fresh = false;
            return false;
        }
        if self.last.as_ref().is_some_and(|(_, last)| last == text) {
            return false;
        }
        self.last = Some((Source::Local, text.to_owned()));
        self.fresh = false;
        !baseline
    }

    // Only an immediate rich replay of a successful plain write is redundant.
    // A matching pending plain transfer still owns its ACK until the write lands.
    fn accept_transfer(&mut self, item: Transfer) -> Option<u64> {
        if !self.enabled || self.generation == 0 || !valid(&item.text) {
            return Some(item.ack_id);
        }
        if !item.plain {
            let pending_plain = self.pending.as_ref().is_some_and(|p| p.plain && p.text == item.text);
            if pending_plain {
                return None;
            }
            if self.fresh && matches!(&self.last, Some((Source::Remote, text)) if *text == item.text) {
                self.fresh = false;
                return None;
            }
        }
        self.fresh = false;
        self.pending.replace(item).map(|old| old.ack_id)
    }

    fn apply(&mut self, focused: bool, write: impl FnOnce(&str) -> bool) -> Option<(u64, bool)> {
        if !focused {
            return None;
        }
        let item = self.pending.take()?;
        let ok = write(&item.text);
        self.fresh = ok && item.plain;
        if ok {
            self.baseline = false;
            self.last = Some((Source::Remote, item.text));
        }
        Some((item.ack_id, ok))
    }
}

#[cfg(target_os = "linux")]
mod sdl {
    use super::{Clipboard, Transfer};
    use crate::{bridge::Core, Screen};
    use sdl2::keyboard::{Mod, Scancode};
    use serde_json::{json, Value};

    fn ack(core: &Core, id: u64, ok: bool) {
        if id != 0 {
            let _ = core.command("clipboard-ack", &json!({"ackId": id, "ok": ok}));
        }
    }

    fn paste_key(key: Scancode, mods: Mod) -> bool {
        (key == Scancode::V && mods.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD))
            || (key == Scancode::Insert && mods.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD))
    }

    #[test]
    fn local_shortcuts_do_not_flush_clipboard() {
        let ctrl_alt = Mod::LCTRLMOD | Mod::LALTMOD;
        for key in [Scancode::Return, Scancode::KpEnter, Scancode::M] {
            assert!(!paste_key(key, ctrl_alt));
        }
        assert!(paste_key(Scancode::V, Mod::RCTRLMOD));
        assert!(paste_key(Scancode::Insert, Mod::LSHIFTMOD));
    }

    impl Clipboard {
        pub fn from_env() -> Self {
            Self::new(std::env::var("YY_CLIPBOARD").ok().as_deref())
        }

        pub fn paste(&mut self, core: &Core, screen: &Screen, key: Scancode, mods: Mod) {
            if paste_key(key, mods) {
                self.event(core, screen);
            }
        }

        pub fn event(&mut self, core: &Core, screen: &Screen) {
            if self.enabled {
                self.update(core, screen, &core.snapshot(), true);
            }
        }

        // The existing 250 ms session refresh drains only the private remote queue.
        // Read SDL on baseline, focus/clipboard events and immediately before paste.
        pub fn update(&mut self, core: &Core, screen: &Screen, state: &Value, event: bool) {
            if !self.enabled {
                return;
            }
            self.session(state["streamGeneration"].as_u64().unwrap_or(0));
            if self.generation == 0 {
                return;
            }
            let focused = self.focus == super::Focus::Active && screen.window.has_input_focus();
            let clipboard = screen.video.clipboard();
            let write = |s: &str| clipboard.set_clipboard_text(s).is_ok();
            for _ in 0..8 {
                let Some(mut item) = core.take_clipboard() else { break };
                let Value::String(text) = item["text"].take() else { continue };
                let transfer = Transfer {
                    text,
                    ack_id: item["ackId"].as_u64().unwrap_or(0),
                    plain: item["source"] == "plain",
                };
                if let Some(id) = self.accept_transfer(transfer) {
                    ack(core, id, false);
                }
                if let Some((id, ok)) = self.apply(focused, write) {
                    ack(core, id, ok);
                }
            }
            if let Some((id, ok)) = self.apply(focused, write) {
                ack(core, id, ok);
            }
            if focused && self.should_read(event, state["textChannelReady"] == true) {
                if let Ok(text) = clipboard.clipboard_text() {
                    if self.local(&text) {
                        let _ = core.command("clipboard-set", &json!({"text": text, "generation": self.generation}));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream() -> Clipboard {
        let mut state = Clipboard::new(None);
        state.session(1);
        state
    }

    fn transfer(text: &str, id: u64) -> Transfer {
        Transfer { text: text.into(), ack_id: id, plain: id != 0 }
    }

    #[test]
    fn baseline_and_local_changes() {
        let mut state = stream();
        assert!(!state.local("private"));
        assert!(!state.local("private"));
        assert!(state.local("新内容😀"));
        assert!(!state.local("新内容😀"));
        assert!(!state.local("a\0b"));
        assert!(!state.local(&"x".repeat(MAX_TEXT + 1)));
        assert!(state.local(&"x".repeat(MAX_TEXT)));
    }

    #[test]
    fn channel_open_retries_a_change_without_polling_local_text() {
        let mut state = stream();
        assert!(state.should_read(false, false));
        assert!(!state.local("baseline"));
        assert!(!state.should_read(false, true));
        assert!(!state.should_read(true, false));
        assert!(!state.should_read(false, false));
        assert!(state.should_read(false, true));
        assert!(state.local("new"));
        assert!(!state.should_read(false, true));
    }

    #[test]
    fn remote_does_not_echo_and_only_one_rich_replay_is_skipped() {
        let mut state = stream();
        state.accept_transfer(transfer("remote", 8));
        assert_eq!(state.apply(true, |s| s == "remote"), Some((8, true)));
        assert!(!state.local("remote"));
        state.accept_transfer(transfer("remote", 0));
        assert_eq!(state.apply(true, |_| panic!()), None);
        state.accept_transfer(transfer("remote", 0));
        assert_eq!(state.apply(true, |_| true), Some((0, true)));
        assert!(state.local("local"));
    }

    #[test]
    fn failed_plain_write_leaves_rich_fallback_alive() {
        let mut state = stream();
        state.accept_transfer(transfer("retry", 3));
        assert_eq!(state.apply(true, |_| false), Some((3, false)));
        state.accept_transfer(transfer("retry", 0));
        assert_eq!(state.apply(true, |_| true), Some((0, true)));
        assert!(!state.local("retry"));
    }

    #[test]
    fn focus_loss_survives_reconnect_and_window_switch_can_keep_focus() {
        let mut state = stream();
        state.switching_window();
        state.after_pump(|| false);
        assert!(state.focus == Focus::Switching);
        state.after_pump(|| true);
        assert!(state.focus == Focus::Active);
        assert!(state.read_on_ready);
        state.focus = Focus::Lost;
        state.session(2);
        state.switching_window();
        state.after_pump(|| panic!());
        assert!(state.focus == Focus::Lost);
    }

    #[test]
    fn unfocused_keeps_latest_and_original_plain_ticket() {
        let mut state = stream();
        state.accept_transfer(transfer("superseded", 1));
        assert_eq!(state.apply(false, |_| panic!()), None);
        assert_eq!(state.accept_transfer(transfer("latest", 2)), Some(1));
        assert_eq!(state.accept_transfer(transfer("latest", 0)), None);
        assert_eq!(state.apply(false, |_| panic!()), None);
        assert_eq!(state.apply(true, |s| s == "latest"), Some((2, true)));
        assert_eq!(state.apply(true, |_| panic!()), None);
    }

    #[test]
    fn disconnect_and_direct_switch_reset_state() {
        let mut state = stream();
        state.local("first");
        state.accept_transfer(transfer("queued", 4));
        state.session(0);
        assert!(state.last.is_none() && state.pending.is_none() && !state.fresh);
        assert!(!state.local("disconnected"));
        state.session(2);
        assert!(!state.local("next"));
        state.accept_transfer(transfer("queued", 5));
        state.session(3);
        assert_eq!(state.apply(true, |_| panic!()), None);
        assert!(!state.local("different"));
    }

    #[test]
    fn disabled_neither_sends_nor_applies() {
        let mut state = Clipboard::new(Some("0"));
        state.session(1);
        assert!(!state.local("one") && !state.local("two"));
        state.accept_transfer(transfer("ignored", 6));
        assert_eq!(state.apply(true, |_| panic!()), None);
        assert!(state.last.is_none());
    }
}
