//! What [`Rolesmith`] makes of rolesmith's answers, in the shapes the real
//! one prints.

use factorium_domain::needs::Lacking;
use factorium_host::{Programs, Rolesmith, Said};

/// rolesmith answering every call with one answer.
struct Answers(bool, &'static str, &'static str);

impl Programs for Answers {
    fn run(&self, program: &str, _: &[&str]) -> Said {
        assert_eq!(program, "rolesmith");
        Said { ok: self.0, out: self.1.into(), err: self.2.into() }
    }
}

fn doctor(ok: bool, out: &'static str, err: &'static str) -> Option<Lacking> {
    Rolesmith(&Answers(ok, out, err)).doctor("/r")
}

const MISSING: &str = r#"{"error":{"kind":"failed","message":"the project lacks 2 thing(s), on this machine:","missing":[
    {"kind":"program","name":"metal","reason":"check `xcrun metal` exits 1","fix":"rolesmith tool install --project /r","from":["felix/ios"]},
    {"kind":"entry","name":"apple","reason":"no optokens Secret","fix":"optokens put apple --fields KEY"},
    {"kind":"program","name":"swift","reason":"check `swift` exits 127","fix":"rolesmith tool install --project /r"}]}}"#;

#[test]
fn a_doctor_that_passes_lacks_nothing_and_one_that_refuses_lacks_what_it_names() {
    assert_eq!(doctor(true, "{\"programs\":[]}", ""), None);
    let l = doctor(false, MISSING, "rolesmith: the project lacks").unwrap();
    let names: Vec<&str> = l.lacks.iter().map(|l| l.name.as_str()).collect();
    assert_eq!((names, l.failed.clone()), (vec!["metal", "apple", "swift"], None));
    assert_eq!(l.fixes(), ["rolesmith tool install --project /r", "optokens put apple --fields KEY"]);
    assert_eq!(
        l.what(),
        "program `metal` (check `xcrun metal` exits 1); entry `apple` (no optokens Secret); program `swift` (check `swift` exits 127)"
    );
}

#[test]
fn a_refusal_naming_nothing_lacks_rolesmiths_own_message() {
    let said = r#"{"error":{"kind":"failed","message":"/r has no rolesmith.toml"}}"#;
    let l = doctor(false, said, "rolesmith: /r has no rolesmith.toml\n").unwrap();
    assert_eq!((l.lacks.len(), l.failed.as_deref()), (0, Some("/r has no rolesmith.toml")));
    let gone = doctor(false, "", "rolesmith: No such file or directory\n").unwrap();
    assert_eq!(gone.failed.as_deref(), Some("No such file or directory"));
    assert_eq!(doctor(false, "", " ").unwrap().failed.as_deref(), Some("it failed and said nothing"));
    assert_eq!(gone.what(), "rolesmith: No such file or directory");
}
