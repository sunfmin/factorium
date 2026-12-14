//! What a run left in the shared temporary directory: only what was made at or after its start
//! (an entry born a day before a gate, missing from its start listing, was blamed
//! on it), whatever its start's names say.

use std::time::Duration;

use factorium_host::tmp::{Listing, list, new_since};

#[test]
fn an_entry_made_before_the_run_is_not_its_even_when_the_start_listing_lacks_it() {
    let dir = std::env::temp_dir().join(format!("factorium-host-tmp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("s-nSZJvQJf")).unwrap();
    std::fs::write(dir.join("s-nSZJvQJf/socket"), "x").unwrap();
    // A file system's clock may lag the system's by a tick: the run starts well after.
    std::thread::sleep(Duration::from_millis(50));
    let read = list(&dir);
    assert!(read.names.contains("s-nSZJvQJf"), "a listing names what is there");
    let missed = Listing { names: Default::default(), at: read.at };
    std::thread::sleep(Duration::from_millis(50));
    std::fs::create_dir(dir.join("web-test.Ab12Cd")).unwrap();

    let (all, new) = new_since(&dir, &missed);
    let names: Vec<&str> = new.iter().map(|e| e.name.as_str()).collect();
    assert_eq!((all, names), (2, vec!["web-test.Ab12Cd"]), "the older entry is not the run's");
    assert!(new_since(&dir, &list(&dir)).1.is_empty(), "nothing new since now");
    std::fs::remove_dir_all(&dir).unwrap();
}
