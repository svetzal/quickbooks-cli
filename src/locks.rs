use std::{
    fs::{File, TryLockError},
    path::PathBuf,
};

use anyhow::{Context, Result};

/// Releases the lock when dropped.
pub trait Held {}

/// Exclusive locks shared by every `qbo` process on this machine. A caller that
/// needs both takes the company's lock first and the configuration lock second.
pub trait Locks {
    fn lock(&self, name: &str) -> Result<Box<dyn Held>>;
}

pub struct FileLocks {
    pub directory: PathBuf,
}

/// The operating system drops the lock with the file handle, so a crashed
/// process never leaves a stale lock behind.
struct LockedFile(#[expect(dead_code, reason = "held only for its lock")] File);

impl Held for LockedFile {}

impl Locks for FileLocks {
    fn lock(&self, name: &str) -> Result<Box<dyn Held>> {
        std::fs::create_dir_all(&self.directory)
            .with_context(|| format!("failed to create {}", self.directory.display()))?;
        let path = self.directory.join(format!("{name}.lock"));
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("failed to open {}", path.display()))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                eprintln!("Waiting for another qbo command to finish...");
                file.lock()
                    .with_context(|| format!("failed to lock {}", path.display()))?;
            }
            Err(TryLockError::Error(error)) => {
                return Err(error).with_context(|| format!("failed to lock {}", path.display()));
            }
        }
        Ok(Box::new(LockedFile(file)))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

    type OnLock = Box<dyn Fn(&str)>;

    /// Fails the test on a nested lock, which would wait forever in production.
    #[derive(Default)]
    pub struct FakeLocks {
        held: Rc<RefCell<BTreeSet<String>>>,
        pub taken: RefCell<Vec<String>>,
        /// Runs just before a lock is granted, as another process's work would.
        pub before: RefCell<Option<OnLock>>,
    }

    impl FakeLocks {
        pub fn is_held(&self, name: &str) -> bool {
            self.held.borrow().contains(name)
        }
    }

    struct FakeHeld(Rc<RefCell<BTreeSet<String>>>, String);

    impl Held for FakeHeld {}

    impl Drop for FakeHeld {
        fn drop(&mut self) {
            self.0.borrow_mut().remove(&self.1);
        }
    }

    impl Locks for FakeLocks {
        fn lock(&self, name: &str) -> Result<Box<dyn Held>> {
            if let Some(before) = self.before.take() {
                before(name);
            }
            self.taken.borrow_mut().push(name.to_owned());
            assert!(
                self.held.borrow_mut().insert(name.to_owned()),
                "deadlock: {name} is already locked"
            );
            Ok(Box::new(FakeHeld(self.held.clone(), name.to_owned())))
        }
    }

    #[test]
    #[ignore = "integration: takes real file locks in a temporary directory"]
    fn a_file_lock_excludes_a_second_holder_until_it_is_dropped() {
        let directory = std::env::temp_dir().join(format!("qbo-locks-{}", uuid::Uuid::new_v4()));
        let locks = FileLocks {
            directory: directory.clone(),
        };
        let held = locks.lock("acme").unwrap();
        let second = File::options()
            .write(true)
            .open(directory.join("acme.lock"))
            .unwrap();
        assert!(matches!(second.try_lock(), Err(TryLockError::WouldBlock)));
        drop(held);
        second.try_lock().unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }
}
