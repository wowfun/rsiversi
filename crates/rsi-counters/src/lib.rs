//! Process-local semantic observations for the paired workbench fixture.
#![forbid(unsafe_code)]

/// Record a semantic operation, optionally evaluating its original expression.
#[cfg(not(feature = "enabled"))]
#[macro_export]
macro_rules! observe {
    ($category:ident) => {};
    ($category:ident, $value:expr $(,)?) => {
        $value
    };
}

/// Record a semantic operation, optionally evaluating its original expression.
#[cfg(feature = "enabled")]
#[macro_export]
macro_rules! observe {
    ($category:ident) => {
        $crate::record($crate::Category::$category)
    };
    ($category:ident, $value:expr $(,)?) => {{
        $crate::observe!($category);
        $value
    }};
}

#[cfg(not(feature = "enabled"))]
pub use std::sync::{Mutex, RwLock};

#[cfg(feature = "enabled")]
pub use active::*;

#[cfg(feature = "enabled")]
mod active {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    /// Positional order of the management reply.
    #[derive(Debug, Copy, Clone)]
    #[repr(usize)]
    pub enum Category {
        Locking,
        Fingerprinting,
        Hashing,
        Serialization,
        Encoding,
        Verification,
        Counting,
        Budgets,
    }

    // The probe observes attempted acquisitions, including poisoned or busy locks.
    // Return the standard library guard directly. Drop and wake policy stay native.
    macro_rules! observed_lock {
        ($name:ident, $($method:ident -> $guard:ty),+) => {
            #[derive(Debug, Default)]
            #[repr(transparent)]
            pub struct $name<T>(std::sync::$name<T>);
            impl<T> $name<T> {
                /// Wraps the standard lock without recording an acquisition.
                pub const fn new(value: T) -> Self {
                    Self(std::sync::$name::new(value))
                }
                /// # Errors
                /// Returns the protected value in a poison error if the lock was poisoned.
                pub fn into_inner(self) -> std::sync::LockResult<T> {
                    self.0.into_inner()
                }
                /// # Errors
                /// Returns the mutable reference in a poison error if the lock was poisoned.
                pub fn get_mut(&mut self) -> std::sync::LockResult<&mut T> {
                    self.0.get_mut()
                }
                $(
                /// # Errors
                /// Preserves the standard lock's poison and any nonblocking acquisition errors.
                pub fn $method(&self) -> $guard {
                    record(Category::Locking);
                    self.0.$method()
                })+
            }
        };
    }
    observed_lock!(Mutex,
        lock -> std::sync::LockResult<std::sync::MutexGuard<'_, T>>,
        try_lock -> std::sync::TryLockResult<std::sync::MutexGuard<'_, T>>
    );
    observed_lock!(RwLock,
        read -> std::sync::LockResult<std::sync::RwLockReadGuard<'_, T>>,
        write -> std::sync::LockResult<std::sync::RwLockWriteGuard<'_, T>>,
        try_write -> std::sync::TryLockResult<std::sync::RwLockWriteGuard<'_, T>>
    );

    static TOTALS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
    thread_local! { static SUPPRESSED: Cell<bool> = const { Cell::new(false) }; }

    /// Record one observation on the current process.
    #[inline]
    pub fn record(category: Category) {
        if !SUPPRESSED.get() {
            TOTALS[category as usize].fetch_add(1, Relaxed);
        }
    }

    /// Read each category, optionally starting a fresh interval for it.
    pub fn snapshot(reset: bool) -> [u64; 8] {
        std::array::from_fn(|i| {
            if reset {
                TOTALS[i].swap(0, Relaxed)
            } else {
                TOTALS[i].load(Relaxed)
            }
        })
    }

    /// Exclude the synchronous work of the observer from the observed program.
    pub fn suppressed<R>(operation: impl FnOnce() -> R) -> R {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                SUPPRESSED.set(self.0);
            }
        }
        let _restore = Restore(SUPPRESSED.replace(true));
        operation()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn observation_preserves_values_and_counts_only_application_work() {
        let mut issued = 0;
        let result = crate::observe!(Locking, {
            issued += 1;
            issued
        });
        assert_eq!((issued, result), (1, 1));
        crate::observe!(Fingerprinting);
        crate::observe!(Hashing);
        crate::observe!(Serialization);
        crate::observe!(Encoding);
        crate::observe!(Verification);
        crate::observe!(Counting);
        crate::observe!(Budgets);
        #[cfg(feature = "enabled")]
        {
            crate::suppressed(|| {
                crate::suppressed(|| crate::observe!(Locking));
                crate::observe!(Encoding);
            });
            assert_eq!(crate::snapshot(false), [1; 8]);
            assert_eq!(crate::snapshot(true), [1; 8]);
            let mutex = crate::Mutex::new(7);
            let active = mutex.lock().unwrap();
            assert!(mutex.try_lock().is_err());
            let shared = crate::RwLock::new(0);
            *shared.write().unwrap() = *active;
            let guard = shared.read().unwrap();
            assert_eq!(*guard, 7);
            assert!(shared.try_write().is_err());
            assert_eq!(crate::snapshot(true), [5, 0, 0, 0, 0, 0, 0, 0]);
            assert_eq!(crate::snapshot(true), [0; 8]);
        }
    }
}
