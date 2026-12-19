//! slimfit's goals and mutant listings. The picker can take a listing with
//! no candidates where a promotion needs a fault and a fix instead.

use factorium_domain::{mutants, pick};
use serde_json::Value;

use crate::Programs;

pub struct Slimfit<'a>(pub &'a dyn Programs);

fn check<'a>(repo: &'a str, target: Option<&'a str>) -> Vec<&'a str> {
    let on = target.into_iter().flat_map(|t| ["--target", t]);
    ["check", "--repo", repo, "--mutants"].into_iter().chain(on).collect()
}

impl Slimfit<'_> {
    /// The picker's or growth reviewer's goal.
    pub fn help(&self, topic: &str) -> Result<String, String> {
        self.output(&["help", topic])
    }

    /// What a picker judges: slimfit's listing of the change's candidates.
    pub fn listing(&self, repo: &str, target: Option<&str>) -> Result<Option<Value>, String> {
        let args = check(repo, target);
        let said = self.0.run("slimfit", &args);
        pick::listing(said.ok, &said.out).map_err(|e| format!("slimfit {}: {e} {}", args.join(" "), said.err.trim()))
    }

    /// The full candidates of functions named in a grouped listing.
    pub fn functions(&self, repo: &str, target: Option<&str>, functions: &[String]) -> Result<Value, String> {
        let mut args = check(repo, target);
        args.extend(functions.iter().flat_map(|f| ["--function", f.as_str()]));
        let out = self.output(&args)?;
        serde_json::from_str(&out).map_err(|e| format!("slimfit {}: {e}: {out}", args.join(" ")))
    }

    /// Whether the change since its merge base with `target` owes a growth
    /// record, read from git alone (`slimfit check --growth`): seconds.
    pub fn growth(&self, repo: &str, target: &str) -> Result<Value, String> {
        let args = ["check", "--repo", repo, "--growth", "--target", target];
        let out = self.output(&args)?;
        serde_json::from_str(&out).map_err(|e| format!("slimfit {}: {e}: {out}", args.join(" ")))
    }

    pub fn promotion(&self, repo: &str, target: &str) -> mutants::ListingAnswer {
        let said = self.0.run("slimfit", &check(repo, Some(target)));
        mutants::listed(said.ok, &said.out, &said.err)
    }

    /// slimfit prints refusals on stdout. Keep both streams on failure.
    fn output(&self, args: &[&str]) -> Result<String, String> {
        let said = self.0.run("slimfit", args);
        if !said.ok {
            return Err(format!("slimfit {}: {} {}", args.join(" "), said.out.trim(), said.err.trim()));
        }
        Ok(said.out)
    }
}
