//! The credential store of the operating system, for `auth login --remember`.

use crate::error::{Error, Result};

const SERVICE: &str = "bictl";

pub fn get(account: &str) -> Result<Option<String>> {
    #[cfg(debug_assertions)]
    if let Some(t) = fake::Store::chosen()? {
        return t.get(account);
    }
    system::get(account).map_err(unavailable)
}

pub fn set(account: &str, secret: &str) -> Result<()> {
    #[cfg(debug_assertions)]
    if let Some(t) = fake::Store::chosen()? {
        return t.set(account, secret);
    }
    system::set(account, secret).map_err(unavailable)
}

/// Deleting something that is not there is fine.
pub fn delete(account: &str) -> Result<()> {
    #[cfg(debug_assertions)]
    if let Some(t) = fake::Store::chosen()? {
        return t.delete(account);
    }
    system::delete(account).map_err(unavailable)
}

fn unavailable(reason: String) -> Error {
    Error::Other(format!("the credential store of the operating system cannot be used: {reason}"))
}

/// Windows Credential Manager and macOS Keychain.
#[cfg(any(windows, target_os = "macos"))]
mod system {
    use super::SERVICE;
    use keyring::{Entry, Error::NoEntry};

    type Result<T> = std::result::Result<T, String>;

    fn entry(account: &str) -> Result<Entry> {
        Entry::new(SERVICE, account).map_err(|e| e.to_string())
    }

    pub fn get(account: &str) -> Result<Option<String>> {
        match entry(account)?.get_password() {
            Ok(s) => Ok(Some(s)),
            Err(NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn set(account: &str, secret: &str) -> Result<()> {
        entry(account)?.set_password(secret).map_err(|e| e.to_string())
    }

    pub fn delete(account: &str) -> Result<()> {
        match entry(account)?.delete_credential() {
            Ok(()) | Err(NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// The Secret Service of GNOME, KDE and others. A library for it would double the number of dependencies, so this runs
/// `secret-tool`, which belongs to libsecret. The secret goes through pipes and is never an argument.
#[cfg(not(any(windows, target_os = "macos")))]
mod system {
    use super::SERVICE;
    use std::{
        io::{ErrorKind, Write},
        process::{Command, Output, Stdio},
    };

    type Result<T> = std::result::Result<T, String>;

    fn run(action: &[&str], account: &str, input: Option<&str>) -> Result<Output> {
        let mut c = Command::new("secret-tool");
        c.args(action).args(["service", SERVICE, "account", account]);
        c.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().map_err(|e| match e.kind() {
            ErrorKind::NotFound => "install secret-tool (package libsecret-tools or libsecret)".into(),
            _ => format!("secret-tool: {e}"),
        })?;
        if let (Some(text), Some(mut pipe)) = (input, child.stdin.take()) {
            // If this fails, the exit code and the error output tell more.
            let _ = pipe.write_all(text.as_bytes());
        }
        child.wait_with_output().map_err(|e| format!("secret-tool: {e}"))
    }

    /// `secret-tool` reports a missing entry with the exit code only.
    fn check(out: &Output) -> Result<bool> {
        let message = String::from_utf8_lossy(&out.stderr);
        match message.trim() {
            _ if out.status.success() => Ok(true),
            "" => Ok(false),
            m => Err(m.into()),
        }
    }

    pub fn get(account: &str) -> Result<Option<String>> {
        let out = run(&["lookup"], account, None)?;
        Ok(if check(&out)? { Some(String::from_utf8_lossy(&out.stdout).into_owned()) } else { None })
    }

    pub fn set(account: &str, secret: &str) -> Result<()> {
        let label = format!("--label={SERVICE}: {account}");
        match check(&run(&["store", &label], account, Some(secret))?)? {
            true => Ok(()),
            false => Err("secret-tool did not store the secret".into()),
        }
    }

    pub fn delete(account: &str) -> Result<()> {
        check(&run(&["clear"], account, None)?).map(|_| ())
    }
}

/// Tests must not touch the credentials of whoever runs them. Released programs do not contain this.
#[cfg(debug_assertions)]
mod fake {
    use super::*;
    use std::{fs, path::PathBuf};

    pub struct Store(PathBuf);

    impl Store {
        /// A directory in place of the store, or `none` for a computer without one.
        pub fn chosen() -> Result<Option<Store>> {
            match std::env::var("BICTL_TEST_STORE") {
                Ok(d) if d == "none" => Err(unavailable("there is none".into())),
                Ok(d) => Ok(Some(Store(d.into()))),
                Err(_) => Ok(None),
            }
        }

        fn file(&self, account: &str) -> PathBuf {
            self.0.join(account.replace(|c: char| !c.is_ascii_alphanumeric(), "_"))
        }

        pub fn get(&self, account: &str) -> Result<Option<String>> {
            Ok(fs::read_to_string(self.file(account)).ok())
        }

        pub fn set(&self, account: &str, secret: &str) -> Result<()> {
            fs::create_dir_all(&self.0)?;
            Ok(fs::write(self.file(account), secret)?)
        }

        pub fn delete(&self, account: &str) -> Result<()> {
            let _ = fs::remove_file(self.file(account));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uses the real store: `cargo test -- --ignored real_store`.
    #[test]
    #[ignore = "writes to the credential store of the operating system"]
    fn real_store_keeps_a_secret() {
        let account = format!("test {} at https://example.com", std::process::id());
        assert_eq!(get(&account).unwrap(), None);
        for secret in ["qwEr+/==:tyUi", "ä second & 'one'"] {
            set(&account, secret).unwrap();
            assert_eq!(get(&account).unwrap().as_deref(), Some(secret));
        }
        delete(&account).unwrap();
        assert_eq!(get(&account).unwrap(), None);
        delete(&account).unwrap();
    }
}
