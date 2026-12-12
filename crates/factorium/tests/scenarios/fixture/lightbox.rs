//! lightbox as the scenarios and truefit's `standin fake` run it, for host's
//! `Lightbox` (crates/host/src/lightbox.rs); held to the real one by truefit's
//! lightbox contract (`truefit.toml`).

use std::path::Path;
use std::sync::Mutex;

use factorium::host::Said;
use serde_json::{Value, json};

use super::{During, FakeHost, StandIn, flag};

/// lightbox as factorium runs it (lightbox 0.1.60): `inbox` answers each project with
/// something for the owner, `{"inbox": [...]}`, from the rows a scenario sets; a store whose directory it cannot make (`--db` under a file), or any read while
/// `inbox-refused` is set, is refused as lightbox refuses it, on stdout, exit 1.
#[derive(Default)]
pub struct FakeLightbox {
    pub during: During,
    /// The projects `inbox` answers, each as lightbox prints it.
    pub inbox: Vec<Value>,
    /// Every read is refused while set ([`FakeLightbox::fault`]).
    refused: bool,
}

/// The failures lightbox can be made to answer (truefit.toml's lightbox
/// `faults`, named by `TRUEFIT_FAULT` to `standin fake`), each as lightbox
/// 0.1.51 refuses (code `store`, exit 1): `inbox-refused`, every `inbox`
/// refused, as one of a store that is no database.
pub const LIGHTBOX_FAULTS: [&str; 1] = ["inbox-refused"];

impl FakeLightbox {
    /// Sets, or clears, the failure `name` (one of [`LIGHTBOX_FAULTS`]).
    pub fn fault(&mut self, name: &str, on: bool) {
        match name {
            "inbox-refused" => self.refused = on,
            _ => panic!("no lightbox fault {name}: {LIGHTBOX_FAULTS:?}"),
        }
    }

    pub(super) fn answer(&self, args: &[&str]) -> Said {
        let db = flag(args, "--db");
        if args.first() != Some(&"inbox") {
            return Said { ok: false, out: String::new(), err: format!("lightbox: no fake for {args:?}") };
        }
        let unmade = !db.is_empty() && Path::new(db).parent().is_some_and(|p| std::fs::create_dir_all(p).is_err());
        let refused = self.refused.then_some("the store: file is not a database");
        if let Some(message) = refused.or(unmade.then_some("the store: File exists (os error 17)")) {
            let fix = "check that the store's path is a file this user can write, or its URL a Postgres database this \
                       user can write, then run the command again";
            // The reader passes the whole refusal on, including the order of the fields.
            let out = format!(
                r#"{{"error":{message},"faults":[{{"code":"store","message":{message},"fix":{fix}}}]}}"#,
                message = json!(message),
                fix = json!(fix),
            );
            return Said { ok: false, out, err: String::new() };
        }
        Said { ok: true, out: format!("{}\n", json!({ "inbox": self.inbox })), err: String::new() }
    }
}

impl StandIn for Mutex<FakeLightbox> {
    fn set_fault(&self, name: &str, on: bool) {
        self.lock().unwrap().fault(name, on);
    }

    fn run(&self, _: &FakeHost, args: &[&str], _: &[(&str, &str)]) -> Said {
        let hook = self.lock().unwrap().during.take();
        if let Some(run) = hook {
            run();
        }
        self.lock().unwrap().answer(args)
    }
}
