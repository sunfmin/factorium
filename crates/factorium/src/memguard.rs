//! The host's memory guard's kills, read from the host's log
//! ([`factorium_domain::memguard`]).

use factorium_domain::memguard::{self, Kill};

use crate::App;

impl App {
    /// The guard's kills from `from` to `to` (ms, on the app's clock), as
    /// `log show` reads them: none on a host whose log has none, or no `log`.
    pub(crate) fn kills(&self, from: i64, to: i64) -> Vec<Kill> {
        let offset = self.clock.offset_min(to);
        // Whole seconds that hold both ends.
        let (start, end) = (memguard::local(from, offset), memguard::local(to.saturating_add(999), offset));
        let args = ["show", "--style", "compact", "--start", &start, "--end", &end, "--predicate", memguard::PREDICATE];
        let said = self.host.programs().run("log", &args);
        let kills = said.out.lines().filter_map(|l| memguard::parse(l, offset));
        kills.filter(|k| (from - 999..=to).contains(&k.at)).collect()
    }
}
