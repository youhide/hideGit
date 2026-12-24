//! A value that says when it may have changed.
//!
//! What is worked out from it is kept beside its number, and is good for as long as the
//! number is the same. Whoever writes to the value does not have to think of that.

use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone)]
pub struct Counted<T> {
    value: T,
    /// No two values that differ have the same one, whichever repository they are of.
    number: u64,
}

fn next() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed)
}

impl<T> Counted<T> {
    pub fn number(&self) -> u64 {
        self.number
    }
}

impl<T> From<T> for Counted<T> {
    fn from(value: T) -> Self {
        Self {
            value,
            number: next(),
        }
    }
}

impl<T: Default> Default for Counted<T> {
    fn default() -> Self {
        T::default().into()
    }
}

impl<T> Deref for Counted<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for Counted<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.number = next();
        &mut self.value
    }
}
