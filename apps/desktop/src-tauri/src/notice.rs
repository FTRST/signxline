//! What the app tells the page without being asked (Plan 4.2 spec §7.1). The page
//! can't listen to events, so it passes a channel once, with the command `watch`.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use tauri::ipc::Channel;

/// The most notices that are kept for a page that isn't there yet.
const MAX_KEPT: usize = 8;

/// `src/api.ts` has the same names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum Notice {
    /// The person wants to end the app, and there is unsaved work or a copy is being
    /// saved.
    CloseAsked,
    /// A file came from outside. The page gets no path: `open_dropped` takes the
    /// token.
    Arrived { token: String },
    #[cfg(test)]
    Numbered { number: usize },
}

/// Sends notices to the page, and keeps them until it can get them.
#[derive(Default)]
pub(crate) struct Notices {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    channel: Option<Channel<Notice>>,
    kept: VecDeque<Notice>,
}

impl Notices {
    pub(crate) fn send(&self, notice: Notice) {
        let mut inner = self.lock();
        if let Some(channel) = &inner.channel
            && channel.send(notice.clone()).is_ok()
        {
            return;
        }
        // To be asked twice would only confuse.
        if notice == Notice::CloseAsked && inner.kept.contains(&notice) {
            return;
        }
        if inner.kept.len() >= MAX_KEPT {
            inner.kept.pop_front();
        }
        inner.kept.push_back(notice);
    }

    /// Sends everything to this channel from now on, first what was kept. With
    /// `close_asked`, the person still waits for that question: a page that was
    /// loaded again has lost it.
    pub(crate) fn watch(&self, channel: Channel<Notice>, close_asked: bool) {
        let mut inner = self.lock();
        if close_asked && !inner.kept.contains(&Notice::CloseAsked) {
            inner.kept.push_back(Notice::CloseAsked);
        }
        while let Some(notice) = inner.kept.front() {
            if channel.send(notice.clone()).is_err() {
                break;
            }
            inner.kept.pop_front();
        }
        inner.channel = Some(channel);
    }

    /// Also held while something is sent, so that the order stays. That waits
    /// for nobody: a channel only leaves a script for the window's thread.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::slice;
    use std::sync::Arc;

    use serde_json::{Value, json};

    use super::*;

    /// A channel, and what came through it.
    fn channel() -> (Channel<Notice>, Arc<Mutex<Vec<Value>>>) {
        let received = Arc::new(Mutex::new(Vec::new()));
        let sink = received.clone();
        let channel = Channel::new(move |body| {
            let notice: Value = body.deserialize().unwrap();
            sink.lock().unwrap().push(notice);
            Ok(())
        });
        (channel, received)
    }

    /// A channel to a page that is gone.
    fn broken_channel() -> Channel<Notice> {
        Channel::new(|_| Err(std::io::Error::other("no page").into()))
    }

    fn numbered(numbers: impl IntoIterator<Item = usize>) -> Vec<Value> {
        let json = |number| json!({ "kind": "numbered", "number": number });
        numbers.into_iter().map(json).collect()
    }

    fn send_numbered(notices: &Notices, numbers: impl IntoIterator<Item = usize>) {
        for number in numbers {
            notices.send(Notice::Numbered { number });
        }
    }

    #[test]
    fn notices_before_watch_are_kept() {
        let notices = Notices::default();
        send_numbered(&notices, 1..=9);
        let (channel, received) = channel();
        notices.watch(channel, false);
        // The first one had to go.
        assert_eq!(*received.lock().unwrap(), numbered(2..=9));

        // Nothing is kept now, and the next one comes at once.
        send_numbered(&notices, [10]);
        assert_eq!(*received.lock().unwrap(), numbered(2..=10));
    }

    #[test]
    fn close_asked_is_kept_once() {
        let notices = Notices::default();
        notices.send(Notice::CloseAsked);
        send_numbered(&notices, [1]);
        notices.send(Notice::CloseAsked);
        let (channel, received) = channel();
        notices.watch(channel, false);
        let asked = json!({ "kind": "closeAsked" });
        let mut expected = vec![asked.clone()];
        expected.extend(numbered([1]));
        assert_eq!(*received.lock().unwrap(), expected);

        // One that arrives is sent each time.
        notices.send(Notice::CloseAsked);
        notices.send(Notice::CloseAsked);
        expected.extend([asked.clone(), asked]);
        assert_eq!(*received.lock().unwrap(), expected);
    }

    #[test]
    fn a_second_channel_replaces_the_first() {
        let notices = Notices::default();
        let (first, by_first) = channel();
        notices.watch(first, false);
        send_numbered(&notices, [1]);
        let (second, by_second) = channel();
        notices.watch(second, false);
        send_numbered(&notices, [2]);
        assert_eq!(*by_first.lock().unwrap(), numbered([1]));
        assert_eq!(*by_second.lock().unwrap(), numbered([2]));
    }

    #[test]
    fn a_page_that_is_loaded_again_is_asked_again() {
        let asked = json!({ "kind": "closeAsked" });
        let notices = Notices::default();
        let (first, by_first) = channel();
        notices.watch(first, false);
        notices.send(Notice::CloseAsked);
        assert_eq!(*by_first.lock().unwrap(), slice::from_ref(&asked));
        let (second, by_second) = channel();
        notices.watch(second, true);
        assert_eq!(*by_second.lock().unwrap(), slice::from_ref(&asked));

        // Not twice if it was kept.
        let notices = Notices::default();
        notices.send(Notice::CloseAsked);
        let (channel, received) = channel();
        notices.watch(channel, true);
        assert_eq!(*received.lock().unwrap(), [asked]);
    }

    #[test]
    fn what_cannot_be_sent_is_kept() {
        let notices = Notices::default();
        send_numbered(&notices, [1]);
        notices.watch(broken_channel(), false);
        send_numbered(&notices, [2]);
        let (channel, received) = channel();
        notices.watch(channel, false);
        assert_eq!(*received.lock().unwrap(), numbered([1, 2]));
    }
}
