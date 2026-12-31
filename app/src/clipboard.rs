//! Plain text only. The stream owns this state, including any deferred SDL write.
use std::time::{Duration, Instant};

const MAX_TEXT: usize = 30 * 1024;
const TRANSFER_TTL: Duration = Duration::from_secs(28);
const PASTE_WAIT: Duration = Duration::from_millis(300);

struct Transfer {
    text: String,
    ack_id: u64,
    plain: bool,
    expires: Instant,
}

struct HeldPaste {
    key: i32,
    releases: Vec<i32>,
    seq: u64,
    finished: bool,
    deadline: Instant,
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
    last_local: Option<String>,
    dirty: bool,
    deferred: bool,
    sync_seq: u64,
    sync_deadline: Option<Instant>,
    held: Option<HeldPaste>,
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
        let read = self.baseline || event || self.pending.is_some() || (self.read_on_ready && ready);
        if read {
            self.read_on_ready = !self.baseline && !ready;
        }
        read
    }

    fn prefer_local(&mut self, text: Option<&str>, nack: impl FnOnce(u64)) -> bool {
        // Never replace an unreadable clipboard or a copy made in another window.
        let changed = self.deferred || text.is_none() || text != self.last_local.as_deref();
        if changed {
            if let Some(old) = self.pending.take() {
                nack(old.ack_id);
            }
        }
        changed
    }

    fn local(&mut self, text: &str) -> bool {
        if !self.enabled || self.generation == 0 {
            return false;
        }
        let baseline = std::mem::take(&mut self.baseline);
        if self.last_local.as_deref() != Some(text) {
            self.last_local = valid(text).then(|| text.to_owned());
            self.dirty = !baseline && !text.is_empty() && self.last_local.is_some();
            self.deferred = self.dirty && self.holding();
            self.sync_deadline = None;
            self.fresh = false;
        }
        if !self.dirty || self.holding() || self.sync_deadline.is_some() {
            return false;
        }
        self.deferred = false;
        self.sync_seq += 1;
        self.sync_deadline = Some(Instant::now() + Duration::from_secs(5));
        true
    }

    fn sync_result(&mut self, seq: u64, status: u64, now: Instant) {
        // The background value may already have changed while this chord still waits.
        if let Some(held) = &mut self.held {
            held.finished |= seq == held.seq && matches!(status, 2 | 3);
        }
        let Some(deadline) = self.sync_deadline else { return };
        if now >= deadline {
            self.sync_deadline = None;
        } else if seq == self.sync_seq && matches!(status, 2 | 3) {
            self.dirty = status != 2;
            self.sync_deadline = None;
        }
    }

    pub fn holding(&self) -> bool {
        self.held.is_some()
    }

    pub fn cancel_paste(&mut self) {
        self.held = None;
    }

    pub fn flush_paste(&mut self, mut emit: impl FnMut(i32, bool)) {
        if let Some(held) = self.held.take() {
            emit(held.key, true);
            for key in held.releases {
                emit(key, false);
            }
        }
    }

    pub fn key(&mut self, key: i32, down: bool, paste: bool, mut emit: impl FnMut(i32, bool)) {
        if let Some(held) = &mut self.held {
            // A fast chord can finish in one SDL batch. Keep its actual releases
            // in order behind the paste key, without synthesizing any modifiers.
            let modifier = matches!((held.key, key), (86, 0xa2 | 0xa3) | (45, 0xa0 | 0xa1));
            if !down && (key == held.key || modifier) {
                held.releases.push(key);
                return;
            }
            self.flush_paste(&mut emit);
        }
        if down && paste && self.sync_deadline.is_some() {
            self.held = Some(HeldPaste {
                key, releases: Vec::new(), seq: self.sync_seq, finished: false, deadline: Instant::now() + PASTE_WAIT,
            });
        } else {
            emit(key, down);
        }
    }

    fn poll_paste(&mut self, now: Instant, emit: impl FnMut(i32, bool)) {
        let Some(held) = &self.held else { return };
        if !held.finished && now < held.deadline {
            return;
        }
        if !held.finished && held.seq == self.sync_seq {
            self.sync_deadline = None; // a later paste must retry this unconfirmed value
        }
        self.flush_paste(emit);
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
            if self.fresh && self.last_local.as_ref() == Some(&item.text) {
                self.fresh = false;
                return None;
            }
        }
        self.fresh = false;
        self.pending.replace(item).map(|old| old.ack_id)
    }

    fn apply(&mut self, focused: bool, write: impl FnOnce(&str) -> bool) -> Option<(u64, bool)> {
        if self.pending.as_ref().is_some_and(|p| p.expires <= Instant::now()) {
            return self.pending.take().map(|p| (p.ack_id, false));
        }
        if !focused {
            return None;
        }
        let item = self.pending.take()?;
        let ok = write(&item.text);
        self.fresh = ok && item.plain;
        if ok {
            self.baseline = false;
            self.last_local = Some(item.text);
            self.dirty = false;
            self.sync_deadline = None;
        }
        Some((item.ack_id, ok))
    }

    fn exchange(
        &mut self,
        incoming: impl Iterator<Item = Transfer>,
        focused: bool,
        read: bool,
        read_text: impl FnOnce() -> Option<String>,
        write: impl Fn(&str) -> bool,
        mut ack: impl FnMut(u64, bool),
    ) -> Option<String> {
        // Drain the core's bounded queue before sampling SDL, including on first focus.
        let incoming: Vec<_> = incoming.take(8).collect();
        let mut upload = None;
        let mut local_wins = false;
        if focused && (read || !incoming.is_empty()) {
            let text = read_text();
            if self.deferred && text.is_none() {
                self.read_on_ready = true;
            }
            local_wins = self.prefer_local(text.as_deref(), |id| ack(id, false));
            upload = text.filter(|s| self.local(s));
        }
        for item in incoming {
            if local_wins {
                ack(item.ack_id, false);
                continue;
            }
            if let Some(id) = self.accept_transfer(item) {
                ack(id, false);
            }
            if let Some((id, ok)) = self.apply(focused, &write) {
                ack(id, ok);
            }
        }
        if let Some((id, ok)) = self.apply(focused, write) {
            ack(id, ok);
        }
        upload
    }
}

#[cfg(target_os = "linux")]
mod sdl {
    use super::{Clipboard, Duration, Instant, Transfer, TRANSFER_TTL};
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

        pub fn prepare_paste(
            &mut self, core: &Core, screen: &Screen, key: Scancode, mods: Mod, emit: impl FnMut(i32, bool),
        ) -> bool {
            if !self.enabled || !paste_key(key, mods) {
                return false;
            }
            let state = core.snapshot();
            self.refresh_for_paste(&state, emit, |c| c.refresh(core, screen, &state, true));
            true
        }

        fn refresh_for_paste(&mut self, state: &Value, emit: impl FnMut(i32, bool), refresh: impl FnOnce(&mut Self)) {
            // Drop stale chords on reconnect, then finish any current chord so local uploads can resume.
            self.sync_state(state);
            self.flush_paste(emit);
            refresh(self);
        }

        fn sync_state(&mut self, state: &Value) {
            self.session(state["streamGeneration"].as_u64().unwrap_or(0));
            self.sync_result(
                state["clipboardSyncSeq"].as_u64().unwrap_or(0),
                state["clipboardSyncStatus"].as_u64().unwrap_or(0),
                Instant::now(),
            );
        }

        pub fn poll(&mut self, core: &Core, screen: &Screen, emit: impl FnMut(i32, bool)) {
            if self.holding() {
                self.sync_state(&core.snapshot());
                self.poll_paste(Instant::now(), emit);
            }
            if self.deferred && !self.holding() && !self.read_on_ready && self.focus == super::Focus::Active {
                self.event(core, screen);
            }
        }

        pub fn event(&mut self, core: &Core, screen: &Screen) {
            if self.enabled {
                self.update(core, screen, &core.snapshot(), true);
            }
        }

        // Read SDL on baseline, focus/clipboard events and immediately before paste.
        pub fn update(&mut self, core: &Core, screen: &Screen, state: &Value, event: bool) {
            if !self.enabled {
                return;
            }
            self.sync_state(state);
            self.refresh(core, screen, state, event);
        }

        fn refresh(&mut self, core: &Core, screen: &Screen, state: &Value, event: bool) {
            if self.generation == 0 {
                return;
            }
            let focused = self.focus == super::Focus::Active && screen.window.has_input_focus();
            let clipboard = screen.video.clipboard();
            let ready = state["textChannelReady"] == true;
            let incoming = std::iter::from_fn(|| core.take_clipboard()).filter_map(|mut item| {
                let Value::String(text) = item["text"].take() else { return None };
                let ack_id = item["ackId"].as_u64().unwrap_or(0);
                let ttl = Duration::from_millis(item["ttlMs"].as_u64().unwrap_or(0));
                Some(Transfer {
                    text,
                    ack_id,
                    plain: item["source"] == "plain",
                    expires: Instant::now() + ttl.min(TRANSFER_TTL),
                })
            });
            let read = focused && self.should_read(event, ready);
            if let Some(text) = self.exchange(
                incoming, focused, read,
                || clipboard.clipboard_text().ok(),
                |s| clipboard.set_clipboard_text(s).is_ok(),
                |id, ok| ack(core, id, ok),
            ) {
                self.upload(text, ready, |name, data| core.command(name, data));
            }
        }

        fn upload(&mut self, text: String, ready: bool, command: impl FnOnce(&str, &Value) -> std::io::Result<()>) {
            let data = json!({"text": text, "generation": self.generation, "syncSeq": self.sync_seq});
            if !ready || command("clipboard-set", &data).is_err() {
                self.read_on_ready = !ready;
                self.sync_deadline = None;
            }
        }
    }

    #[test]
    fn back_to_back_paste_uploads_new_copy_between_chords() {
        for (key, modifier, ack) in [(86, 0xa2, true), (45, 0xa1, false)] {
            let mut state = Clipboard::new(None);
            state.session(1);
            state.local("baseline");
            let mut keys = Vec::new();
            state.key(modifier, true, false, |k, down| keys.push((k, down)));
            assert!(state.local("A"));
            state.key(key, true, true, |_, _| panic!());
            state.key(key, false, false, |_, _| panic!());
            assert!(!state.local("B") && state.deferred);

            let mut sent = None;
            let snapshot = json!({"streamGeneration": 1, "clipboardSyncSeq": 1, "clipboardSyncStatus": 1});
            state.refresh_for_paste(&snapshot, |k, down| keys.push((k, down)), |state| {
                let upload = state.exchange(
                    std::iter::empty(), true, true, || Some("B".into()), |_| panic!(), |_, _| panic!(),
                );
                if let Some(text) = upload {
                    state.upload(text, true, |name, data| {
                        assert_eq!(name, "clipboard-set");
                        sent = Some(data.clone());
                        Ok(())
                    });
                }
            });
            assert_eq!(sent, Some(json!({"text": "B", "generation": 1, "syncSeq": 2})));
            assert_eq!(keys, [(modifier, true), (key, true), (key, false)]);
            state.key(key, true, true, |_, _| panic!("early paste"));
            state.key(key, false, false, |_, _| panic!());
            state.key(modifier, false, false, |_, _| panic!());
            let deadline = state.held.as_ref().unwrap().deadline;
            let before = deadline - Duration::from_millis(1);
            state.sync_result(1, 2, before);
            state.poll_paste(before, |_, _| panic!("stale ACK"));
            if ack {
                state.sync_result(2, 2, before);
            }
            state.poll_paste(if ack { before } else { deadline }, |k, down| keys.push((k, down)));
            assert_eq!(keys, [
                (modifier, true), (key, true), (key, false), (key, true), (key, false), (modifier, false),
            ]);
            state.poll_paste(deadline, |_, _| panic!("duplicate paste"));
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
        Transfer { text: text.into(), ack_id: id, plain: id != 0, expires: Instant::now() + TRANSFER_TTL }
    }

    fn held_ctrl_v() -> Clipboard {
        let mut state = stream();
        assert!(!state.local("baseline"));
        assert!(state.local("A"));
        state.key(86, true, true, |_, _| panic!());
        state.key(86, false, false, |_, _| panic!());
        state.key(0xa2, false, false, |_, _| panic!());
        state
    }

    #[test]
    fn first_focus_drains_core_before_baseline_and_never_uploads_it() {
        for reconnect in [false, true] {
            let mut state = stream();
            if reconnect {
                state.local("previous session");
                state.focus = Focus::Lost;
                state.session(2);
                assert!(state.focus == Focus::Lost && state.pending.is_none());
                state.focus = Focus::Active;
            }
            let drained = std::cell::Cell::new(0);
            let queue = [transfer("old", 41), transfer("older", 42)].into_iter()
                .inspect(|_| drained.set(drained.get() + 1));
            let mut acks = Vec::new();
            let read = state.should_read(reconnect, true);
            let upload = state.exchange(queue, true, read, || {
                assert_eq!(drained.get(), 2);
                Some("private".into())
            }, |_| panic!("overwrote local copy"), |id, ok| acks.push((id, ok)));
            assert_eq!(acks, [(41, false), (42, false)]);
            assert_eq!(upload, None);
            assert_eq!(state.last_local.as_deref(), Some("private"));
            assert!(!state.local("private") && state.sync_seq == 0);
            assert!(state.local("copied after focus"));
        }
    }

    #[test]
    fn local_update_waits_for_held_sequence_then_syncs_the_new_copy() {
        for status in [1, 2, 3] {
            let mut state = held_ctrl_v();
            let deadline = state.held.as_ref().unwrap().deadline;
            let before = deadline - Duration::from_millis(1);
            assert!(!state.local("B"));
            assert!(state.dirty && state.deferred);
            assert_eq!(state.sync_seq, 1);
            state.sync_result(2, 2, before);
            state.poll_paste(before, |_, _| panic!("unrelated ACK"));
            let mut acks = Vec::new();
            let upload = state.exchange(
                std::iter::once(transfer("remote", 9)), true, true,
                || Some("B".into()), |_| panic!("overwrote deferred copy"), |id, ok| acks.push((id, ok)),
            );
            assert_eq!(acks, [(9, false)]);
            assert!(upload.is_none());
            state.sync_result(1, status, before);
            let mut keys = Vec::new();
            state.poll_paste(if status == 1 { deadline } else { before }, |k, down| keys.push((k, down)));
            assert_eq!(keys, [(86, true), (86, false), (0xa2, false)]);
            assert!(state.deferred && state.dirty && state.local("B"));
            assert_eq!(state.sync_seq, 2);
            assert!(!state.deferred && !state.local("B"));
        }
    }

    #[test]
    fn remote_write_cannot_release_paste_before_ack_or_deadline() {
        for ack in [false, true] {
            let mut state = held_ctrl_v();
            let deadline = state.held.as_ref().unwrap().deadline;
            let before = deadline - Duration::from_millis(1);
            state.accept_transfer(transfer("remote", 7));
            assert_eq!(state.apply(true, |_| true), Some((7, true)));
            state.poll_paste(before, |_, _| panic!("early paste"));
            if ack {
                state.sync_result(1, 2, before);
            }
            let mut keys = Vec::new();
            state.poll_paste(if ack { before } else { deadline }, |k, down| keys.push((k, down)));
            assert_eq!(keys, [(86, true), (86, false), (0xa2, false)]);
            assert!(!state.local("remote"));
        }
    }

    #[test]
    fn pointer_packets_follow_queued_paste_and_ctrl_release() {
        use crate::input::key_event;
        for action in ["mouse_press", "mouse_release", "mouse_scroll", "touch_native"] {
            let mut state = held_ctrl_v();
            let packet = serde_json::json!({"action": action});
            let mut sent = Vec::new();
            crate::send_pointer(&mut state, packet.clone(), |v| sent.push(v));
            assert_eq!(sent, [key_event(86, true), key_event(86, false), key_event(0xa2, false), packet]);
            state.poll_paste(Instant::now() + PASTE_WAIT, |_, _| panic!("duplicate paste"));
        }
    }

    #[test]
    fn release_and_disconnect_cancel_queued_chord() {
        let mut state = held_ctrl_v();
        crate::release(None, &mut crate::input::InputState::default(), &mut state);
        assert!(!state.holding());
        let mut state = held_ctrl_v();
        state.session(0);
        assert!(!state.holding());
        state.poll_paste(Instant::now() + PASTE_WAIT, |_, _| panic!());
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
        assert!(state.should_read(true, false)); // compare on focus even if TEXT is down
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
    fn focus_drops_expired_transfer_and_preserves_a_new_local_copy() {
        let mut state = stream();
        assert!(!state.local("before"));
        state.accept_transfer(transfer("expired", 7));
        assert_eq!(state.apply(false, |_| panic!()), None);
        state.pending.as_mut().unwrap().expires -= TRANSFER_TTL + Duration::from_secs(1);
        assert!(!state.prefer_local(Some("before"), |_| panic!()));
        assert_eq!(state.apply(true, |_| panic!()), Some((7, false)));

        state.accept_transfer(transfer("stale", 8));
        assert_eq!(state.apply(false, |_| panic!()), None);
        assert!(state.should_read(true, false));
        let mut rejected = None;
        assert!(state.prefer_local(Some("fresh"), |id| rejected = Some(id)));
        assert_eq!(rejected, Some(8));
        assert!(state.local("fresh"));
        assert_eq!(state.apply(true, |_| panic!()), None);

        state.session(2);
        state.accept_transfer(transfer("before baseline", 9));
        assert!(state.prefer_local(Some("private"), |id| assert_eq!(id, 9)));
        assert!(!state.local("private"));
        assert_eq!(state.apply(true, |_| panic!()), None);
    }

    #[test]
    fn failed_sync_retries_and_background_ack_never_pastes() {
        let mut state = stream();
        state.local("baseline");
        assert!(state.local("new"));
        let failed = state.sync_seq;
        state.sync_result(failed, 3, Instant::now());
        assert!(state.dirty && state.local("new"));
        assert!(state.sync_seq > failed);
        state.sync_result(failed, 2, Instant::now());
        assert!(state.dirty && state.sync_deadline.is_some());
        state.sync_result(state.sync_seq, 2, Instant::now());
        state.poll_paste(Instant::now(), |_, _| panic!());
        assert!(!state.dirty && !state.local("new"));
    }

    #[test]
    fn user_paste_waits_for_matching_ack_and_forwards_each_edge_once() {
        for (key, modifier) in [(86, 0xa2), (45, 0xa1)] {
            let mut state = stream();
            state.local("baseline");
            assert!(state.local("new"));
            state.key(key, true, true, |_, _| panic!());
            state.key(key, false, false, |_, _| panic!());
            state.key(modifier, false, false, |_, _| panic!());
            state.sync_result(state.sync_seq + 1, 2, Instant::now());
            state.poll_paste(Instant::now(), |_, _| panic!());
            state.sync_result(state.sync_seq, 2, Instant::now());
            let mut keys = Vec::new();
            state.poll_paste(Instant::now(), |k, down| keys.push((k, down)));
            assert_eq!(keys, [(key, true), (key, false), (modifier, false)]);
            state.poll_paste(Instant::now(), |_, _| panic!());
        }
    }

    #[test]
    fn paste_timeout_failure_interruption_and_focus_loss() {
        let mut state = stream();
        state.local("baseline");
        for failure in [false, true] {
            assert!(state.local("new"));
            state.key(86, true, true, |_, _| panic!());
            let now = if failure {
                state.sync_result(state.sync_seq, 3, Instant::now());
                Instant::now()
            } else {
                Instant::now() + Duration::from_millis(300)
            };
            let mut keys = Vec::new();
            state.poll_paste(now, |k, down| keys.push((k, down)));
            state.key(86, false, false, |k, down| keys.push((k, down)));
            assert_eq!(keys, [(86, true), (86, false)]);
            assert!(state.dirty);
        }
        assert!(state.local("new"));
        for (key, down) in [(65, false), (65, true)] {
            state.key(86, true, true, |_, _| panic!());
            state.key(86, false, false, |_, _| panic!());
            let mut keys = Vec::new();
            state.key(key, down, false, |k, d| keys.push((k, d)));
            assert_eq!(keys, [(86, true), (86, false), (key, down)]);
        }
        state.key(86, true, true, |_, _| panic!());
        state.cancel_paste();
        state.sync_result(state.sync_seq, 2, Instant::now());
        state.poll_paste(Instant::now(), |_, _| panic!());
    }

    #[test]
    fn disconnect_and_direct_switch_reset_state() {
        let mut state = stream();
        state.local("first");
        state.accept_transfer(transfer("queued", 4));
        state.session(0);
        assert!(state.last_local.is_none() && state.pending.is_none() && !state.fresh);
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
        assert!(state.last_local.is_none());
    }
}
