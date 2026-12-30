//! Engines (PDFium, ffmpeg, LibreOffice, AI models) load once and stay
//! warm, but a failed attempt is never remembered: a slow first start, a
//! model downloaded later or LibreOffice installed later all work on the
//! next try, without restarting Spinvert.

use std::sync::Mutex;

pub struct Lazy<T: 'static>(Mutex<Option<&'static T>>);

impl<T: Send + Sync + 'static> Lazy<T> {
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// The cached value, or `init`'s; only a success is kept.
    pub fn get_or_try<E>(&self, init: impl FnOnce() -> Result<T, E>) -> Result<&'static T, E> {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = *slot {
            return Ok(v);
        }
        let v: &'static T = Box::leak(Box::new(init()?));
        *slot = Some(v);
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::Lazy;

    #[test]
    fn failures_are_retried_successes_are_kept() {
        static L: Lazy<u32> = Lazy::new();
        assert!(L.get_or_try(|| Err::<u32, ()>(())).is_err());
        assert_eq!(L.get_or_try(|| Ok::<u32, ()>(7)), Ok(&7));
        assert_eq!(L.get_or_try(|| Ok::<u32, ()>(9)), Ok(&7), "kept warm");
    }
}
