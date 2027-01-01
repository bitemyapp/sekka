//! One busy interval per wl_buffer. A second commit can arrive while the first
//! is still cached, or while a Pixman texture still reads the same storage.
//! A legacy release lets the client overwrite *all* of it.

use std::num::NonZeroUsize;
use wayland_server::{protocol::wl_buffer::WlBuffer, Resource};

use super::ShmBufferUserData;

aizome_typestate::machine! {
    #[derive(Debug)]
    pub(super) struct Usage over () {
        #[derive(Debug, Clone, Copy)]
        stored(Copy) Phase;
        typed State;
        states { Idle, Reading(NonZeroUsize), Destroyed }
    }
}

impl Default for Usage {
    fn default() -> Self {
        Self::new(())
    }
}

impl<'s> Reading<'s> {
    fn share(self) -> Self {
        Self::enter(
            self.ctx,
            self.data.checked_add(1).expect("more readers than address space"),
        )
    }

    fn finish(self) -> (State<'s>, bool) {
        match NonZeroUsize::new(self.data.get() - 1) {
            Some(n) => (Self::enter(self.ctx, n).into(), false),
            None => (Idle::enter(self.ctx, ()).into(), true),
        }
    }
}

impl Usage {
    fn commit(&mut self) {
        self.with_typed((), |state| {
            let next = match state {
                State::Idle(s) => Reading::enter(s.ctx, NonZeroUsize::MIN).into(),
                State::Reading(s) => s.share().into(),
                State::Destroyed(s) => s.into(),
            };
            (next, ())
        });
    }

    fn borrow(&mut self) -> bool {
        self.with_typed(false, |state| match state {
            State::Reading(s) => (s.share().into(), true),
            other => (other, false),
        })
    }

    fn finish(&mut self) -> bool {
        self.with_typed(false, |state| match state {
            State::Reading(s) => s.finish(),
            State::Destroyed(s) => (s.into(), false),
            State::Idle(_) => unreachable!("finished an uncommitted SHM use"),
        })
    }

    pub(super) fn destroy(&mut self) {
        self.with_typed((), |state| {
            let ctx = match state {
                State::Idle(s) => s.ctx,
                State::Reading(s) => s.ctx,
                State::Destroyed(s) => s.ctx,
            };
            (Destroyed::enter(ctx, ()).into(), ())
        });
    }
}

/// One committed read, moved through the transaction cache into the renderer.
/// Sharing an existing read (e.g. Pixman) must participate in the same count.
#[derive(Debug)]
pub(crate) struct ShmUse(WlBuffer);

impl ShmUse {
    pub(crate) fn commit(buffer: WlBuffer) -> Result<Self, WlBuffer> {
        let Some(data) = buffer.data::<ShmBufferUserData>() else {
            return Err(buffer);
        };
        data.usage.lock().unwrap().commit();
        Ok(Self(buffer))
    }

    #[cfg(feature = "renderer_pixman")]
    pub(crate) fn borrow(buffer: &WlBuffer) -> Option<Self> {
        let data = buffer.data::<ShmBufferUserData>()?;
        data.usage.lock().unwrap().borrow().then(|| Self(buffer.clone()))
    }

    pub(crate) fn buffer(&self) -> &WlBuffer {
        &self.0
    }
}

impl Drop for ShmUse {
    fn drop(&mut self) {
        let data = self.0.data::<ShmBufferUserData>().unwrap();
        // Serialize the event with both a new commit and wl_buffer.destroy.
        // Do not hand a stale idle notification to another thread.
        let mut usage = data.usage.lock().unwrap();
        if usage.finish() {
            self.0.release();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Usage;

    #[test]
    fn release_only_at_the_end_of_each_busy_interval() {
        let mut usage = Usage::default();
        assert!(!usage.borrow());
        usage.commit();
        assert!(usage.borrow());
        usage.commit();
        assert!(!usage.finish());
        assert!(!usage.finish());
        assert!(usage.finish());
        usage.commit();
        assert!(usage.finish());
    }

    #[test]
    fn destruction_silences_outstanding_and_pending_attachments() {
        let mut usage = Usage::default();
        usage.commit();
        usage.destroy();
        usage.commit();
        assert!(!usage.borrow());
        assert!(!usage.finish());
        assert!(!usage.finish());
    }
}
