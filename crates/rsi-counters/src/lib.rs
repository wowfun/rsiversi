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
            assert_eq!(crate::snapshot(true), [0; 8]);
        }
    }
}
