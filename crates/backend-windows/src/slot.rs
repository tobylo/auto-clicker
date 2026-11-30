//! What the runtime hands the message thread to show (the tray's content,
//! the on-screen display's): the latest only, with one post on its way at
//! most to wake the thread.
//!
//! Content in the slot is always taken. Either its post is on its way, or
//! Windows refused the post (the thread's queue is full) and the content is
//! marked missed: a refused post leaves a queue to work through, and after
//! each message the message loop takes what was missed
//! ([`crate::message_thread`]), never content whose post is still on its
//! way. Only a window that is gone drops it.

use std::io;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The latest content for the message thread, until it takes it.
pub(crate) struct Slot<T>(Mutex<Held<T>>);

/// What the slot holds: the content, and whether no post is on its way
/// for it.
struct Held<T> {
    content: Option<T>,
    missed: bool,
}

impl<T> Default for Slot<T> {
    fn default() -> Slot<T> {
        Slot(Mutex::new(Held {
            content: None,
            missed: false,
        }))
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
        let mut slot = self.held();
        if slot.content.replace(content).is_some() {
            return Ok(());
        }
        match wake() {
            Err(err) if err.kind() == io::ErrorKind::NotConnected => {
                slot.content = None;
                Err(err)
            }
            Err(err) => {
                slot.missed = true;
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
        let mut slot = self.held();
        slot.missed = false;
        slot.content.take()
    }

    /// Whether what waits has no post on its way: the message loop takes
    /// it.
    pub(crate) fn missed(&self) -> bool {
        self.held().missed
    }

    /// The thread could not take what waits when its post came: the
    /// message loop takes it.
    pub(crate) fn miss(&self) {
        self.held().missed = true;
    }

    /// Puts `content` in the slot as a refused post leaves it.
    #[cfg(test)]
    pub(crate) fn fill(&self, content: T) {
        let mut slot = self.held();
        slot.content = Some(content);
        slot.missed = true;
    }

    /// Puts `content` in the slot as if its post were on its way, so only
    /// that post, or the window's end, takes it.
    #[cfg(test)]
    pub(crate) fn fill_on_its_way(&self, content: T) {
        let mut slot = self.held();
        slot.content = Some(content);
        slot.missed = false;
    }

    /// Whether content waits.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> bool {
        self.held().content.is_some()
    }

    fn held(&self) -> MutexGuard<'_, Held<T>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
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
        assert!(slot.waiting() && slot.missed());
        // Still waiting: the next replaces it and posts nothing.
        let posted = Cell::new(false);
        slot.give(2, "test", || {
            posted.set(true);
            Ok(())
        })
        .unwrap();
        assert!(!posted.get());
        assert!(slot.missed());
        assert_eq!(slot.take(), Some(2));
        assert!(!slot.waiting() && !slot.missed());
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
        // Its post is on its way: the message loop leaves it to the post.
        assert!(!slot.missed());
        // Nothing is content too.
        slot.give(None, "test", post).unwrap();
        assert_eq!(slot.take(), Some(None));
        slot.give(Some(4), "test", post).unwrap();
        assert_eq!(posts.get(), 2);
    }
}
