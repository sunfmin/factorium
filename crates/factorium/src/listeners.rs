//! The two `lark-cli event consume` listeners the daemon keeps running while `feishu_owner` is
//! set (ADR 0041): each started, read for what it printed, restarted by the tick once it exited,
//! and its standing recorded: ready, down, or not ready past `listen_bound`. What they heard is
//! applied by [`crate::answers`].

use factorium_domain::notice::{self, Key, NoticeLog};
use factorium_domain::settings::{Settings, Time};
use factorium_host::Followed;
use serde_json::{Value, json};

use crate::feishu::{self, Feishu, MESSAGES, TAPS};
use crate::{Answer, App};

/// A listener the daemon runs: since when, whether it said it is ready, the last it said, and
/// what it printed not handled yet.
pub(crate) struct Listener {
    follow: Box<dyn Followed>,
    started: i64,
    ready: bool,
    said: Vec<String>,
    printed: factorium_host::Printed,
}

impl Listener {
    fn start(feishu: &Feishu<'_>, key: &str) -> Listener {
        let (ready, said, printed) = Default::default();
        Listener { follow: feishu.listen(key), started: feishu.now, ready, said, printed }
    }

    /// Whether it printed what is to be handled now: a line, or that it is ready.
    fn heard(&mut self) -> bool {
        let p = self.follow.take();
        self.printed.out.extend(p.out);
        self.printed.err.extend(p.err);
        !self.printed.out.is_empty() || (!self.ready && self.printed.err.iter().any(|e| feishu::ready(e)))
    }
}

/// What the listeners heard, to handle.
#[derive(Default)]
pub(crate) struct Heard {
    pub taps: Vec<String>,
    pub messages: Vec<String>,
    /// The listeners that said they are ready since last asked.
    pub ready: Vec<&'static str>,
    /// The listeners that exited, with what they said last.
    exited: Vec<(&'static str, String)>,
    /// The listeners not ready since longer than `listen_bound`.
    unready: Vec<(&'static str, String)>,
}

impl App {
    /// Whether any listener printed what is to be handled now; every one is taken, not only
    /// up to the first that printed something.
    pub(crate) fn any_heard(&self) -> bool {
        self.memory.lock().unwrap().listeners.values_mut().map(Listener::heard).filter(|h| *h).count() > 0
    }

    /// No listener runs: `feishu_owner` is unset.
    pub(crate) fn unlisten(&self) {
        self.memory.lock().unwrap().listeners.clear();
    }

    /// What the listeners printed since last asked, and their standing recorded, into `did`;
    /// each not running started, if `restart` (the tick's, never between ticks).
    pub(crate) async fn supervise(
        &self,
        feishu: &Feishu<'_>,
        settings: &Settings,
        restart: bool,
        did: &mut Vec<Value>,
    ) -> Answer<Heard> {
        let heard = self.listened(feishu, restart, settings.ms(Time::ListenBound));
        for (key, said) in heard.exited.iter().chain(&heard.unready) {
            let (log, listen) = (self.state::<NoticeLog>(notice::notices_id()).await?, Key::Listen(key.to_string()));
            let failing = log.failing.contains_key(&listen);
            if heard.exited.iter().any(|(k, _)| k == key) || !failing {
                did.push(json!({ "listener": key, "down": said }));
            }
            if !failing {
                self.submit::<notice::RecordFailed>(notice::Fail { key: listen, said: said.clone() }).await?;
            }
        }
        for key in &heard.ready {
            did.push(json!({ "listener": key, "ready": true }));
            self.submit::<notice::RecordListening>(notice::Listen { key: Key::Listen(key.to_string()) }).await?;
        }
        Ok(heard)
    }

    /// What the listeners printed since last asked; each not running started, if `restart`.
    fn listened(&self, feishu: &Feishu<'_>, restart: bool, bound: i64) -> Heard {
        let mut heard = Heard::default();
        let mut m = self.memory.lock().unwrap();
        for key in [TAPS, MESSAGES] {
            if let Some(l) = m.listeners.get_mut(key) {
                l.heard();
                let printed = std::mem::take(&mut l.printed);
                let lines = if key == TAPS { &mut heard.taps } else { &mut heard.messages };
                lines.extend(printed.out);
                if !l.ready && printed.err.iter().any(|e| feishu::ready(e)) {
                    l.ready = true;
                    heard.ready.push(key);
                }
                l.said.extend(printed.err.into_iter().filter(|e| !feishu::ready(e)));
                let keep = l.said.len().saturating_sub(5);
                l.said.drain(..keep);
                if !l.ready && restart && feishu.now - l.started >= bound {
                    let said = format!("not ready after {} s: {}", bound / 1000, l.said.join("\n"));
                    heard.unready.push((key, said));
                }
                if let Some(code) = l.follow.exited() {
                    let code = code.map_or("a signal".to_string(), |c| format!("exit {c}"));
                    heard.exited.push((key, format!("exited ({code}): {}", l.said.join("\n"))));
                    m.listeners.remove(key);
                }
            }
            if restart && !m.listeners.contains_key(key) {
                m.listeners.insert(key, Listener::start(feishu, key));
            }
        }
        heard
    }

    /// Whether the messages' listener is up: the owner's chat is listed only then.
    pub(crate) fn messages_listening(&self) -> bool {
        self.memory.lock().unwrap().listeners.get(MESSAGES).is_some_and(|l| l.ready)
    }
}
