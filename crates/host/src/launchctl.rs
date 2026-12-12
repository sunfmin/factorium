//! launchd jobs as launchctl sees them. A failed print means the job is absent.

use std::path::Path;

use crate::Programs;

pub struct Launchctl<'a>(pub &'a dyn Programs);

impl Launchctl<'_> {
    pub fn loaded(&self, target: &str) -> bool {
        self.0.run("launchctl", &["print", target]).ok
    }

    pub fn bootout(&self, target: &str) -> Result<(), String> {
        self.change(&["bootout", target])
    }

    pub fn bootstrap(&self, domain: &str, file: &Path) -> Result<(), String> {
        self.change(&["bootstrap", domain, &file.to_string_lossy()])
    }

    fn change(&self, args: &[&str]) -> Result<(), String> {
        self.0.run("launchctl", args).result("launchctl", args).map(drop)
    }
}
