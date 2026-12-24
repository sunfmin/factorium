//! A session that moves HOME also moves the default keychain. Without one,
//! saving a login opens a system dialog, even in a headless session.

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::Path;
use std::process::Command;

use super::{Harness, Login};

impl Harness {
    /// Give a replacement HOME its own unlocked login keychain before the
    /// session starts. Several sessions can start in one kept home at once.
    pub fn prepare_keychain(self, user_home: &Path, home: &Path) -> io::Result<()> {
        if !matches!(self.login(), Login::Machine { user_dir: "HOME" }) {
            return Ok(());
        }
        let home = home.canonicalize()?;
        if home == user_home.canonicalize()? {
            return Err(io::Error::other("refusing to configure the host user's keychain"));
        }
        let lock = fs::File::open(&home)?;
        lock.lock()?;
        let library = home.join("Library");
        let dir = library.join("Keychains");
        let prefs = library.join("Preferences");
        let key = dir.join("login.keychain-db");
        // A pre-existing link could redirect security to the user's own files.
        for path in [&library, &dir, &prefs, &prefs.join("com.apple.security.plist"), &dir.join("login.keychain"), &key]
        {
            match path.symlink_metadata() {
                Ok(m) if m.is_symlink() || (m.is_file() && m.nlink() > 1) => {
                    return Err(io::Error::other(format!("refusing a linked keychain path: {}", path.display())));
                }
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        for path in [&dir, &prefs] {
            fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
        }
        // Not `output_alone`, which is factorium-host's: harness does not depend on host (docs/adr/0066).
        #[allow(clippy::disallowed_methods)]
        let security = |verb: &str, args: &[&str]| {
            let out = Command::new("/usr/bin/security").env("HOME", &home).arg(verb).args(args).arg(&key).output()?;
            if out.status.success() || (verb == "unlock-keychain" && out.status.code() == Some(51) && unlocked(&key)) {
                return Ok(());
            }
            let why = String::from_utf8_lossy(&out.stderr);
            Err(io::Error::other(format!("security {verb} for {}: {}", key.display(), why.trim())))
        };
        if !key.try_exists()? {
            security("create-keychain", &["-p", ""])?;
        }
        // Unlock before changing settings so a locked keychain needs no UI.
        security("unlock-keychain", &["-p", ""])?;
        security("set-keychain-settings", &[])?;
        security("list-keychains", &["-d", "user", "-s"])?;
        security("default-keychain", &["-d", "user", "-s"])
    }
}

/// On macOS 27 security can report errSecAuthFailed (exit 51) even after
/// unlocking login.keychain-db. Check that exact file without prompting.
#[allow(unsafe_code)]
fn unlocked(path: &Path) -> bool {
    use std::ffi::{CString, c_char, c_void};
    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecKeychainOpen(path: *const c_char, key: *mut *const c_void) -> i32;
        fn SecKeychainGetStatus(key: *const c_void, status: *mut u32) -> i32;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(value: *const c_void);
    }
    let Ok(path) = CString::new(path.as_os_str().as_encoded_bytes()) else { return false };
    let (mut key, mut status) = (std::ptr::null(), 0);
    // SAFETY: path is NUL-terminated, both outputs are writable, and a
    // successful open gives us one retained reference to release.
    unsafe {
        if SecKeychainOpen(path.as_ptr(), &mut key) != 0 {
            return false;
        }
        let ok = SecKeychainGetStatus(key, &mut status) == 0;
        CFRelease(key);
        ok && status & 1 != 0 // kSecUnlockStateStatus
    }
}
