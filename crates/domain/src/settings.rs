//! The host's settings: its bounds and shares. One stream; each setting has
//! a default, and the `settings` command changes one at a time. The host's
//! named resources (a device every checkout's workers share) are declared
//! here too, each with its slots and a note (factorium#284).
//!
//! Callers ask by variant: a [`Setting`] for a share, size or count in its
//! own unit, a [`Time`] for a bound in ms. Only the CLI names one by text.

use std::collections::BTreeMap;

use factum_core::Aggregate;
use serde::{Deserialize, Serialize};

use crate::{command, id, no};

/// Backend CLI used when the host has set none.
pub const DEFAULT_BACKEND: &str = "factorium-rex";

pub fn settings_id() -> factum_core::Uuid {
    id("settings")
}

/// Each setting's one home: its variant, name, default, unit and what it
/// bounds, in the order the CLI lists them; a time's unit is seconds, and a
/// text's default may be none (unset). The enums, the listings and each
/// `row` are made from it.
macro_rules! settings {
    ($($s:ident $name:literal $default:literal $unit:ident $what:literal;)*
     ; time: $($t:ident $tname:literal $tdefault:literal $twhat:literal;)*
     ; text: $($x:ident $xname:literal $xdefault:expr, $xwhat:literal;)*) => {
        /// A time a setting bounds. Kept in seconds; read in ms.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Time { $($t),* }

        /// Every setting there is.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Setting { $($s,)* Time(Time) }

        /// Every setting, in the order the CLI lists them.
        const ALL: &[Setting] = &[$(Setting::$s,)* $(Setting::Time(Time::$t)),*];

        impl Setting {
            fn row(self) -> (&'static str, u64, Unit, &'static str) {
                match self {
                    $(Setting::$s => ($name, $default, Unit::$unit, $what),)*
                    $(Setting::Time(Time::$t) => ($tname, $tdefault, Unit::Seconds, $twhat),)*
                }
            }
        }

        /// A setting whose value is text, listed after the others.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Text { $($x),* }

        impl Text {
            const ALL: &[Text] = &[$(Text::$x),*];

            fn row(self) -> (&'static str, Option<&'static str>, &'static str) {
                match self {
                    $(Text::$x => ($xname, $xdefault, $xwhat),)*
                }
            }
        }
    };
}

#[rustfmt::skip]
settings! {
    CpuBusyMax "cpu_busy_max" 90 Percent "the heavy queue starts a command beside what runs only while the CPU's busy share, the cost of those started since that reading and its own cost stay at or under this; a command's cost is the cores its last 5 runs took (4 with none); it holds no worker's start";
    MemoryFreeMin "memory_free_min" 15 Percent "admission starts no worker, and the queue nothing beside what runs, while less memory than this is free";
    MemoryUsedMaxMib "memory_used_max_mib" 0 Mib "nor while more memory than this is used, measured as top's `PhysMem used` (all but the free pages): to keep under the bound of the host's memory guard, a job of the host's that kills the largest process past it; 0: off, until the owner gives the guard's own measure";
    DiskFloorGib "disk_floor_gib" 20 Gib "nor while less disk than this is free; worktrees' target/ are reclaimed";
    WorkersPerCheckout "workers_per_checkout" 6 Count "a checkout with this many live workers, those in landing and those parked among them, starts no other but an urgent issue's, a promotion's mutants issue or one a parked worker of its own waits for";
    WorkerCpuShare "worker_cpu_share" 50 Percent "one worker past this share of the CPU is hot";
    WorkerMemoryGib "worker_memory_gib" 16 Gib "one worker past this resident memory is hot";
    WorkerProcsMax "worker_procs_max" 400 Count "one worker past this many processes is hot";
    TickFailuresMax "tick_failures_max" 3 Count "this many ticks failing in a row go to the watch";
    MovedRedsMax "moved_reds_max" 4 Count "a landing that does not merge because proving moved again counts as a first red at most this many times in a row";
    RoundsMax "rounds_max" 3 Count "a watch episode starts at most this many rounds; past them it is unresolved, the owner's";
    ; time:
    HotFor "hot_for" 120 "a share held this long makes a worker hot";
    SilentBound "silent_bound" 1800 "a worker idle this long without done, or hung with its turn open, goes to the watch";
    HoldBound "hold_bound" 1800 "a heavy command running while another waits for the host is ended this long after the later of its start and the oldest wait (none is ended while nothing waits): TERM to every process of its session, KILL what is left 2 s later, the one way any run is ended (its own limit, a `[cut]`'s `limit` among them); its tail then ends `ended: it held others up past the hold bound of <bound>s`";
    DownBound "down_bound" 600 "a named resource whose probe has failed this long, while nothing holds it, is repaired though no entry asks for it (once in its down episode, as one asked for), and is a doctor finding";
    StallBound "stall_bound" 600 "a heavy queue that starts nothing, or a landing no fast gate runs or waits for on a line that has not moved, this long goes to the watch; so do a landing's or a promotion's pushes that origin refuses in a row (an archived repo's at the first), as `push:<checkout>:landing` or `:promotion`; so does an idle worker every background process of which gained no CPU time this long, nor anything beneath it, none starting or ending, each such process named in its episode; but where all it waits on is a `cat`, `tail`, `grep` or `python -` reading a stdin that never closes, factorium ends that one and tells the worker, and the watch hears only if the tree still has not moved this long after (told on macOS alone)";
    PromotionBound "promotion_bound" 3600 "the oldest unpromoted landing waits at most this long";
    MutantsBound "mutants_bound" 1800 "a promotion waits at most this long, from its filing, for the issue that picks and runs the mutants of what it promotes, where slimfit holds them at the base";
    CutBound "cut_bound" 86400 "the oldest uncut promotion waits at most this long";
    CutRetry "cut_retry" 900 "a cut that failed in a step tries once more this long after, and is a finding only if that fails too; 0 tries no more; not one whose release host had no room (`factorium help factorium-toml`)";
    CutRoomBound "cut_room_bound" 86400 "a cut whose release host had no room (its step or `wait` exited 75) is tried again at a growing distance, at most an hour, and is a finding only once this long passed since the first such try; it is tried on past it";
    FormulaBound "formula_bound" 5400 "a version tagged on origin whose formula Homebrew has not yet (another host's cut under way) is waited for this long from when its tag was first seen, asked for once a minute, before it is a finding: longer than a release run and its repeat";
    TasksBound "tasks_bound" 86400 "idle work's tasks run this long past `every` without an idle host run anyway, at background priority";
    LookEvery "look_every" 300 "the watch's look runs this often";
    RoundBound "round_bound" 3600 "a watch round lasts at most this long";
    RoundAgain "round_again" 1800 "a watch episode still standing this long after its round ended starts another";
    HeldFor "held_for" 1800 "admission held for one reason this long goes to the watch";
    TickEvery "tick_every" 10 "the daemon ticks this often";
    HeavyKeep "heavy_keep" 600 "a worker's or a program's heavy command that left the queue unstarted (refused, or its waiter gone) keeps its place this long: asked again, it takes it";
    QueueWaitBound "queue_wait_bound" 300 "the heavy queue's oldest, with nothing running, waits at most this long for the memory used to fall under `memory_used_max_mib`";
    PickBound "pick_bound" 600 "a worker's second agent (`worker pick-mutants`, `worker review-growth`) is ended, red, past this";
    UpgradeEvery "upgrade_every" 3600 "a daemon whose host cuts no version of its own formula upgrades it from the tap this often, while no line move runs";
    SwapHoldMax "swap_hold_max" 900 "a swap to a linked binary proven here, held this long by what runs beside the ticks (line moves, but not a cut in its `wait`, which runs on through the swap; the upgrade, notices, the chat's listing), starts no more of that work until what holds it ended, then swaps; none running is ended. Nor does a landing stack, or a landing gate that waits start, until the swap, except while the steps of a cut that declares no `wait` hold it (they may wait on a remote runner); a cut's install, brief, lets none in. Doctor names a held swap, its versions and what holds it, and a landing it holds unstacked or an overdue promotion or cut it holds unstarted";
    StarveBound "starve_bound" 14400 "one waiting this long for a resource goes ahead of all others, oldest first, however long it declared it holds";
    LandingFirstBound "landing_first_bound" 300 "a landing's gate goes ahead of a worker's or a program's heavy command waiting for `host` only until it has waited this long: then the two go oldest first; `starve_bound` orders named resources' holds, not this";
    HoldDefault "hold_default" 1800 "a command that declares no hold of its resource is read as holding it this long, in the shortest-first order of its queue";
    NoticeBound "notice_bound" 1800 "a notice to the owner that fails to send, or its card to be replaced, this long goes to the watch; each tick tries it again";
    ListenBound "listen_bound" 300 "a listener for the owner's answers on Feishu (`lark-cli event consume`) not ready this long, as it keeps exiting or never says it is, goes to the watch; each tick starts again one that exited";
    FollowBound "follow_bound" 1800 "an owner's answer on Feishu whose issue no worker has started on this long gets one reply saying so, with its status and what it waits for";
    DuplicateWindow "duplicate_window" 21600 "`worker file` and `issue add` list the open issues of the checkout that other workers filed this recently, and file only once the filer waits on one or names each distinct; 0 lists none";
    OwnerChatBound "owner_chat_bound" 1800 "a turn of the owner chat (`owner_chat_dir`) running this long is interrupted, its terminal left open, and the owner told so with what it had said";
    ; text:
    Moontractor "moontractor" Some("off"), "on allows local owner submissions through `moontractor submit` with `feishu_owner` set. Turning it off leaves accepted notices and receipts intact";
    FeishuOwner "feishu_owner" None, "the owner's Feishu open_id (`ou_…`): each ask and the owner's part of each watch report go to him there as a card at once, and the Decided records in a daily digest; unset (`\"\"`), nothing is sent";
    TasksWindow "tasks_window" Some("00:00-08:00"), "an issue idle work filed (one listing its `tasks`, not a promotion's mutants issue) starts only within this daily window, HH:MM-HH:MM in the host's local time (it may pass midnight), and after the other ready issues; outside it, it stays ready, held by the window, as doctor's `ready` says with when it opens, and the tasks line a busy host runs late starts only inside it (one that would fall due outside, in the window before); none urgent is held, nor one an open issue the window does not hold waits for, nor one already started, whose worker begins no other task once the window it started in closes; `off`: nothing is held";
    DigestAt "digest_at" Some("08:30"), "the daily digest of Decided records is sent at this time of day, HH:MM, in the host's local time";
    OwnerChatDir "owner_chat_dir" None, "the directory, absolute, where the owner's Feishu messages that quote no card are answered: each chat's turns typed into one interactive Claude Code session there, in a terminal of its own he can watch and type in, resumed until he says `/new`, its answer replied on Feishu; unset (`\"\"`), the bot replies that he is to quote a card";
    Backend "backend" Some(DEFAULT_BACKEND), "the workspace and terminal backend CLI on PATH (`factorium-rex`, `factorium-orca`, or any program that takes the calls of `factorium help backend`); unset (`\"\"`) uses `factorium-rex`";
}

impl Text {
    pub fn all() -> impl Iterator<Item = Text> {
        Self::ALL.iter().copied()
    }

    pub fn named(name: &str) -> Option<Text> {
        Self::all().find(|t| t.name() == name)
    }

    pub fn name(self) -> &'static str {
        self.row().0
    }

    pub fn default(self) -> Option<&'static str> {
        self.row().1
    }

    pub fn what(self) -> &'static str {
        self.row().2
    }

    /// `value` as it is kept, or why it is refused: an empty one unsets it.
    fn checked(self, value: &str) -> Result<Option<String>, String> {
        let v = value.trim();
        if v.is_empty() {
            return Ok(None);
        }
        match self {
            Text::Moontractor if !matches!(v, "on" | "off") => Err("set moontractor to on or off".into()),
            Text::FeishuOwner if !v.starts_with("ou_") || v.contains(char::is_whitespace) => {
                Err(format!("`{v}` is no Feishu open_id: one is `ou_` and letters and digits"))
            }
            Text::DigestAt if crate::when::minute_of_day(v).is_none() => {
                Err(format!("`{v}` is no time of day: give one as HH:MM, e.g. 08:30"))
            }
            Text::TasksWindow if v != "off" && crate::when::window(v).is_err() => Err(format!(
                "`{v}` is no window such as `00:00-08:00`, nor `off`: two times of day, HH:MM, that differ"
            )),
            Text::OwnerChatDir if !v.starts_with('/') => {
                Err(format!("`{v}` is no absolute directory: give one as /Users/…"))
            }
            _ => Ok(Some(v.to_string())),
        }
    }
}

/// What a setting's value counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Percent,
    Gib,
    Mib,
    Count,
    Seconds,
}

impl Unit {
    pub fn name(self) -> &'static str {
        match self {
            Unit::Percent => "percent",
            Unit::Gib => "GiB",
            Unit::Mib => "MiB",
            Unit::Count => "count",
            Unit::Seconds => "seconds",
        }
    }
}

use Setting as S;
use Time as T;

impl Setting {
    /// Every setting, in listing order.
    pub fn all() -> impl Iterator<Item = Setting> {
        ALL.iter().copied()
    }

    /// The setting the CLI calls `name`, if there is one.
    pub fn named(name: &str) -> Option<Setting> {
        Self::all().find(|s| s.name() == name)
    }

    pub fn name(self) -> &'static str {
        self.row().0
    }

    pub fn default(self) -> u64 {
        self.row().1
    }

    pub fn unit(self) -> Unit {
        self.row().2
    }

    /// What the setting bounds.
    pub fn what(self) -> &'static str {
        self.row().3
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub set: BTreeMap<String, u64>,
    /// The text settings set, by name.
    #[serde(default)]
    pub texts: BTreeMap<String, String>,
    /// The named resources, by name.
    #[serde(default)]
    pub resources: BTreeMap<String, Resource>,
}

/// A named resource: how many hold it at once, and what it is; and, for
/// one that can die under its holders (a VM's Docker), the shell line that
/// answers whether it is up (exit 0) and the one that brings it back.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resource {
    pub slots: u64,
    pub note: Option<String>,
    /// Run each tick: failing, the resource is down, and what asks for it waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe: Option<String>,
    /// Run once in a down episode, once `heavy::PROBES_BEFORE_REPAIR` probes in a row have failed, while
    /// nothing holds the resource and an entry waiting asks for it (`heavy::Queue::asking`) or it has
    /// been down past `down_bound`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<String>,
}

impl Settings {
    /// The setting, in its unit: what was set, or its default.
    pub fn get(&self, setting: Setting) -> u64 {
        self.set.get(setting.name()).copied().unwrap_or_else(|| setting.default())
    }

    /// A text setting: what was set, or its default; none, unset.
    pub fn text(&self, text: Text) -> Option<&str> {
        self.texts.get(text.name()).map(String::as_str).or(text.default())
    }

    /// The backend for new worktrees and sessions (ADR 0070).
    pub fn backend(&self) -> &str {
        self.text(Text::Backend).unwrap_or(DEFAULT_BACKEND)
    }

    /// A time setting, in ms.
    pub fn ms(&self, time: Time) -> i64 {
        self.get(S::Time(time)) as i64 * 1000
    }

    /// The daily window idle work's issues start in (`tasks_window`), on a
    /// host `offset` minutes east of UTC; none: `off`.
    pub fn tasks_window(&self, offset: i32) -> Option<crate::heavy::Window> {
        let (from, to) = crate::when::window(self.text(Text::TasksWindow).filter(|v| *v != "off")?).ok()?;
        Some(crate::heavy::Window { from, to, offset })
    }

    /// How each resource's queue is ordered: `starve_bound`, `hold_default`
    /// and `landing_first_bound`.
    pub fn order(&self) -> crate::heavy::queue::Order {
        let (starve, default) = (self.ms(T::StarveBound), self.ms(T::HoldDefault));
        crate::heavy::queue::Order { starve, default, landing_first: self.ms(T::LandingFirstBound) }
    }

    /// The slots of each named resource `names` asks for that is declared;
    /// else the first not declared, refused.
    pub fn slots(&self, names: &[String]) -> Result<BTreeMap<String, u64>, String> {
        let mut slots = BTreeMap::new();
        for name in names.iter().filter(|n| n.as_str() != crate::heavy::HOST) {
            let Some(r) = self.resources.get(name) else {
                let declared: Vec<&String> = self.resources.keys().collect();
                return Err(format!(
                    "the host declares no resource {name} (it declares {declared:?}, and `host`): the owner \
                     declares one with `factorium settings --resource {name} --slots 1 [--note <what it is>]`"
                ));
            };
            slots.insert(name.clone(), r.slots);
        }
        Ok(slots)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum SettingsEvent {
    SettingSet(Set),
    /// A text setting set, or, `None`, back to its default.
    TextSet {
        name: String,
        value: Option<String>,
    },
    ResourceSet {
        name: String,
        resource: Resource,
    },
    ResourceRemoved {
        name: String,
    },
}

pub struct HostSettings;

impl Aggregate for HostSettings {
    const NAME: &'static str = "settings";
    type State = Settings;
    type Event = SettingsEvent;

    fn evolve(s: &mut Settings, event: SettingsEvent) {
        match event {
            SettingsEvent::SettingSet(Set { name, value }) => {
                s.set.insert(name, value);
            }
            SettingsEvent::TextSet { name, value: Some(v) } => {
                s.texts.insert(name, v);
            }
            SettingsEvent::TextSet { name, value: None } => {
                s.texts.remove(&name);
            }
            SettingsEvent::ResourceSet { name, resource } => {
                s.resources.insert(name, resource);
            }
            SettingsEvent::ResourceRemoved { name } => {
                s.resources.remove(&name);
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Set {
    pub name: String,
    pub value: u64,
}

command!(SetSetting, "settings.set", HostSettings, Set, |_p| settings_id(), |s, p, now| {
    let Some(setting) = Setting::named(&p.name) else {
        return no("no_setting", format!("there is no setting {}", p.name));
    };
    crate::only(s.get(setting) != p.value, SettingsEvent::SettingSet(p.clone()))
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetTextValue {
    pub name: String,
    /// Empty: unset, back to its default.
    pub value: String,
}

command!(SetText, "settings.text", HostSettings, SetTextValue, |_p| settings_id(), |s, p, now| {
    let Some(text) = Text::named(&p.name) else {
        return no("no_setting", format!("there is no setting {}", p.name));
    };
    let value = text.checked(&p.value).or_else(|m| no("bad_value", m))?;
    crate::only(s.texts.get(text.name()) != value.as_ref(), SettingsEvent::TextSet { name: p.name.clone(), value })
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Declare {
    pub name: String,
    /// Its slots and note; none: it is no longer declared.
    pub resource: Option<Resource>,
}

command!(DeclareResource, "settings.resource", HostSettings, Declare, |_p| settings_id(), |s, p, _now| {
    let name = p.name.as_str();
    if name == crate::heavy::HOST {
        return no("host_resource", "`host` is the host's load, by the room rule: it is not declared".to_string());
    }
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c)) {
        return no("bad_resource", format!("{name:?}: a resource's name is letters, digits, `_`, `-` and `.`"));
    }
    Ok(match &p.resource {
        Some(r) if r.slots == 0 => return no("bad_resource", "a resource has one slot at least".to_string()),
        Some(r) if s.resources.get(name) != Some(r) => {
            vec![SettingsEvent::ResourceSet { name: name.into(), resource: r.clone() }]
        }
        None if s.resources.contains_key(name) => vec![SettingsEvent::ResourceRemoved { name: name.into() }],
        _ => Vec::new(),
    })
});
