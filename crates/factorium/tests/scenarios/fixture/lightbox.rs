//! lightbox as the scenarios and truefit's `standin fake` run it, for host's
//! `Lightbox` (crates/host/src/lightbox.rs); held to the real one by truefit's
//! lightbox contract (`truefit.toml`).

use std::path::Path;

use factorium::host::Said;
use serde_json::{Value, json};

use super::flag;

/// lightbox as factorium runs it (lightbox 0.1.47): `inbox` answers each project with
/// pictures waiting and the cards they are dealt into for the owner's verdict, `{"inbox": [...]}`, from the rows a scenario
/// sets; a store whose directory it cannot make (`--db` under a file), or any read while a
/// scenario sets `refused`, is refused as lightbox refuses it, on stdout, exit 1.
#[derive(Default)]
pub struct FakeLightbox {
    /// The projects `inbox` answers, each as lightbox prints it.
    pub inbox: Vec<Value>,
    /// The fault every read is refused with, while set.
    pub refused: Option<String>,
}

impl FakeLightbox {
    pub(super) fn answer(&self, args: &[&str]) -> Said {
        let db = flag(args, "--db");
        if args.first() != Some(&"inbox") {
            return Said { ok: false, out: String::new(), err: format!("lightbox: no fake for {args:?}") };
        }
        let unmade = !db.is_empty() && Path::new(db).parent().is_some_and(|p| std::fs::create_dir_all(p).is_err());
        if let Some(message) = self.refused.as_deref().or(unmade.then_some("the store: File exists (os error 17)")) {
            let fault = json!({ "code": "store", "message": message, "fix": "check that the store's path is a file this user can write" });
            return Said {
                ok: false,
                out: json!({ "error": message, "faults": [fault] }).to_string(),
                err: String::new(),
            };
        }
        Said { ok: true, out: format!("{}\n", json!({ "inbox": self.inbox })), err: String::new() }
    }
}
