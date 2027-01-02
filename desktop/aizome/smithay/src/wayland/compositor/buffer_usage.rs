//! Retained readers keep counting after destruction, completing explicit points
//! at the final reader while suppressing the legacy release event.

use std::num::NonZeroUsize;

aizome_typestate::machine! {
    #[derive(Debug)]
    pub(super) struct BufferUsage over () {
        #[derive(Debug, Clone, Copy)]
        stored(Copy) Phase;
        typed State;
        states { Idle, Reading(NonZeroUsize), Silenced(NonZeroUsize) }
    }
}

impl<'s> Reading<'s> {
    #[inline]
    fn share(self) -> Self {
        Self::enter(
            self.ctx,
            self.data.checked_add(1).expect("more readers than address space"),
        )
    }

    #[inline]
    fn finish(self) -> (State<'s>, Option<bool>) {
        match NonZeroUsize::new(self.data.get() - 1) {
            Some(n) => (Self::enter(self.ctx, n).into(), None),
            None => (Idle::enter(self.ctx, ()).into(), Some(true)),
        }
    }
}

impl<'s> Silenced<'s> {
    #[inline]
    fn share(self) -> Self {
        Self::enter(
            self.ctx,
            self.data.checked_add(1).expect("more readers than address space"),
        )
    }

    #[inline]
    fn finish(self) -> (State<'s>, Option<bool>) {
        match NonZeroUsize::new(self.data.get() - 1) {
            Some(n) => (Self::enter(self.ctx, n).into(), None),
            None => (Idle::enter(self.ctx, ()).into(), Some(false)),
        }
    }
}

impl BufferUsage {
    #[inline]
    pub(super) fn committed() -> Self {
        let mut usage = Self::new(());
        usage.commit();
        usage
    }

    #[inline]
    pub(super) fn commit(&mut self) {
        self.with_typed((), |state| {
            let next = match state {
                State::Idle(s) => Reading::enter(s.ctx, NonZeroUsize::MIN).into(),
                State::Reading(s) => s.share().into(),
                State::Silenced(s) => s.share().into(),
            };
            (next, ())
        });
    }

    #[inline]
    pub(super) fn silence(&mut self) {
        self.with_typed((), |state| {
            let next = match state {
                State::Reading(s) => Silenced::enter(s.ctx, s.data).into(),
                other => other,
            };
            (next, ())
        });
    }

    /// Only the final reader returns whether legacy release is permitted.
    #[inline]
    pub(super) fn finish(&mut self) -> Option<bool> {
        self.with_typed(None, |state| match state {
            State::Reading(s) => s.finish(),
            State::Silenced(s) => s.finish(),
            State::Idle(_) => unreachable!("finished an uncommitted buffer use"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::BufferUsage;
    use std::{mem::size_of, num::NonZeroUsize};

    #[test]
    fn silenced_intervals_keep_counting_without_rearming_release() {
        let mut usage = BufferUsage::committed();
        usage.commit();
        usage.silence();
        assert_eq!(usage.finish(), None);
        usage.commit();
        assert_eq!(usage.finish(), None);
        assert_eq!(usage.finish(), Some(false));
        usage.commit();
        assert_eq!(usage.finish(), Some(true));
    }

    #[test]
    fn typed_usage_fits_the_previous_count_and_permission_storage() {
        assert!(size_of::<BufferUsage>() <= size_of::<(NonZeroUsize, bool)>());
    }
}
