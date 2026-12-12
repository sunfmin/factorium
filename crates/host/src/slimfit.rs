//! slimfit's goals and mutant listings. The picker can take a listing with
//! no candidates where a promotion needs a fault and a fix instead.

use factorium_domain::{mutants, pick};
use serde_json::Value;

use crate::Programs;

pub struct Slimfit<'a>(pub &'a dyn Programs);

/// A promotion's listing, or its fault and possible fix.
pub type Promotion = Result<Value, (String, Option<String>)>;

fn check<'a>(repo: &'a str, target: Option<&'a str>) -> Vec<&'a str> {
    let mut args = vec!["check", "--repo", repo, "--mutants"];
    if let Some(t) = target {
        args.extend(["--target", t]);
    }
    args
}

impl Slimfit<'_> {
    /// The picker's or growth reviewer's goal.
    pub fn help(&self, topic: &str) -> Result<String, String> {
        self.output(&["help", topic])
    }

    /// What a picker judges, parsed for checking its answer and verbatim for the question.
    pub fn listing(&self, repo: &str, target: Option<&str>) -> Result<Option<(Value, String)>, String> {
        let args = check(repo, target);
        let said = self.0.run("slimfit", &args);
        let listed = pick::listing(said.ok, &said.out)
            .map_err(|e| format!("slimfit {}: {e} {}", args.join(" "), said.err.trim()))?;
        Ok(listed.map(|v| (v, said.out)))
    }

    /// The full candidates of functions named in a grouped listing.
    pub fn functions(&self, repo: &str, target: Option<&str>, functions: &[String]) -> Result<Value, String> {
        let mut args = check(repo, target);
        args.extend(functions.iter().flat_map(|f| ["--function", f.as_str()]));
        let out = self.output(&args)?;
        serde_json::from_str(&out).map_err(|e| format!("slimfit {}: {e}: {out}", args.join(" ")))
    }

    pub fn promotion(&self, repo: &str, target: &str) -> Promotion {
        let said = self.0.run("slimfit", &check(repo, Some(target)));
        mutants::listed(said.ok, &said.out, &said.err)
    }

    /// slimfit prints refusals on stdout. Keep both streams on failure.
    fn output(&self, args: &[&str]) -> Result<String, String> {
        let said = self.0.run("slimfit", args);
        if said.ok {
            Ok(said.out)
        } else {
            Err(format!("slimfit {}: {} {}", args.join(" "), said.out.trim(), said.err.trim()))
        }
    }
}
