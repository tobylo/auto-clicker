//! What the runtime hands the message thread to show (the tray's content,
//! the on-screen display's): the latest only, with one post on its way at
//! most to wake the thread.
//!
//! Content in the slot is always taken. Either a post is on its way, or
//! Windows refused the post (the thread's queue is full) and the thread
//! takes it after the message it is handling: a refused post leaves a queue
//! to work through, and the message loop looks in the slots after each
//! message ([`crate::message_thread`]). Only a window that is gone drops
//! it.

use std::io;
use std::sync::{Mutex, PoisonError};

/// The latest content for the message thread, until it takes it.
pub(crate) struct Slot<T>(Mutex<Option<T>>);

impl<T> Default for Slot<T> {
    fn default() -> Slot<T> {
        Slot(Mutex::new(None))
    }
}

impl<T> Slot<T> {
    /// Puts `content` in the slot, replacing what waits; when nothing
    /// waited, `wake` posts to the thread. A refusal keeps the content for
    /// the thread to take after its next message, and is logged as `what`.
    ///
    /// # Errors
    /// The window is gone ([`io::ErrorKind::NotConnected`]): nothing is
    /// kept, and the next content is told so too.
    pub(crate) fn give(
        &self,
        content: T,
        what: &str,
        wake: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.replace(content).is_some() {
            return Ok(());
        }
        match wake() {
            Err(err) if err.kind() == io::ErrorKind::NotConnected => {
                *slot = None;
                Err(err)
            }
            Err(err) => {
                auto_clicker_core::log::line(format_args!(
                    "auto-clicker: the message thread's queue refused the {what}; \
                     it takes it after the message in hand: {err}"
                ));
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }

    /// The content waiting, if any.
    pub(crate) fn take(&self) -> Option<T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// Puts `content` in the slot without a post, as one Windows refused
    /// leaves it.
    #[cfg(test)]
    pub(crate) fn fill(&self, content: T) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(content);
    }

    /// Whether content waits.
    pub(crate) fn waiting(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn refused(kind: io::ErrorKind) -> impl FnOnce() -> io::Result<()> {
        move || Err(io::Error::from(kind))
    }

    #[test]
    fn a_refused_post_keeps_the_content_for_the_thread() {
        let slot = Slot::default();
        slot.give(1, "test", refused(io::ErrorKind::Other)).unwrap();
        assert!(slot.waiting());
        // Still waiting: the next replaces it and posts nothing.
        let posted = Cell::new(false);
        slot.give(2, "test", || {
            posted.set(true);
            Ok(())
        })
        .unwrap();
        assert!(!posted.get());
        assert_eq!(slot.take(), Some(2));
        assert!(!slot.waiting());
    }

    #[test]
    fn a_window_gone_keeps_nothing_and_says_so() {
        let slot = Slot::default();
        let err = slot
            .give(1, "test", refused(io::ErrorKind::NotConnected))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotConnected);
        assert_eq!(slot.take(), None);
    }

    #[test]
    fn content_on_its_way_is_replaced_without_another_post() {
        let slot = Slot::default();
        let posts = Cell::new(0);
        let post = || {
            posts.set(posts.get() + 1);
            Ok(())
        };
        slot.give(None, "test", post).unwrap();
        slot.give(Some(3), "test", post).unwrap();
        assert_eq!(posts.get(), 1);
        // Nothing is content too.
        slot.give(None, "test", post).unwrap();
        assert_eq!(slot.take(), Some(None));
        slot.give(Some(4), "test", post).unwrap();
        assert_eq!(posts.get(), 2);
    }
}
