//! Request generations: answers to requests that a newer request superseded
//! are dropped, and the code that applies an answer can't skip the check.

use core::fmt;
use core::marker::PhantomData;

// Invariant in 'id: brands from nested scopes cannot be shortened to
// the same lifetime. K marks a request kind without storing a K.
type Brand<'id, K> = PhantomData<fn(&'id ()) -> (&'id (), K)>;

/// The latest request of one kind from one issuer. `K` names the kind;
/// `'id` brands this particular issuer and every ticket it makes. Create an
/// issuer with [`with`](Self::with) or [`with_async`](Self::with_async),
/// around the event loop or other owner that keeps it between requests.
///
/// The brand occupies no storage. Tickets remain one `u64`, and checking
/// them compares only the request number: another issuer's ticket is a
/// different type, even when both issuers use the same `K`.
///
/// ```
/// use aizome_typestate::Generation;
/// enum Scan {}
/// Generation::<Scan>::with(|mut scans| {
///     let first = scans.issue();
///     let second = scans.issue();
///     assert!(scans.check(first).is_none());
///     assert_eq!(scans.check(second).map(|c| c.ticket()), Some(second));
/// });
/// ```
///
/// A ticket of another kind doesn't type-check:
///
/// ```compile_fail,E0308
/// use aizome_typestate::Generation;
/// enum Scan {}
/// enum Save {}
/// Generation::<Scan>::with(|mut scans| {
///     Generation::<Save>::with(|mut saves| {
///         let save = saves.issue();
///         let _ = scans.check(save);
///     });
/// });
/// ```
///
/// Two issuers of the same kind keep their tickets separate:
///
/// ```
/// use aizome_typestate::Generation;
/// enum Scan {}
/// Generation::<Scan>::with(|mut first| {
///     let ticket = first.issue();
///     Generation::<Scan>::with(|mut second| {
///         second.retire();
///         let other = second.issue();
///         assert!(second.check(other).is_some());
///         assert!(first.check(ticket).is_some());
///     });
/// });
/// ```
///
/// Exchanging their tickets doesn't compile, even at the same request number:
///
/// ```compile_fail
/// use aizome_typestate::Generation;
/// enum Scan {}
/// Generation::<Scan>::with(|mut first| {
///     let ticket = first.issue();
///     Generation::<Scan>::with(|mut second| {
///         let _ = second.issue();
///         let _ = second.check(ticket);
///     });
/// });
/// ```
///
/// Nor can retiring an issuer that has never issued a request make another
/// issuer's ticket current:
///
/// ```compile_fail
/// use aizome_typestate::Generation;
/// enum Scan {}
/// Generation::<Scan>::with(|mut first| {
///     let ticket = first.issue();
///     Generation::<Scan>::with(|mut second| {
///         second.retire();
///         let _ = second.is_current(ticket);
///     });
/// });
/// ```
pub struct Generation<'id, K> {
    latest: u64,
    brand: Brand<'id, K>,
}

impl<K> Generation<'_, K> {
    /// Runs an owner with a new issuer. No request has been issued yet.
    /// The issuer and its tickets cannot escape this scope, and there is no
    /// way to create a second issuer with the same brand.
    ///
    /// A scoped worker can carry a ticket and return it with its answer:
    ///
    /// ```
    /// use aizome_typestate::Generation;
    /// enum Scan {}
    /// Generation::<Scan>::with(|mut scans| {
    ///     let ticket = scans.issue();
    ///     let returned = std::thread::scope(|scope| {
    ///         scope.spawn(move || ticket).join().unwrap()
    ///     });
    ///     assert!(scans.is_current(returned));
    /// });
    /// ```
    ///
    /// A ticket cannot outlive its issuer. Workers and futures that carry
    /// it must finish inside the scope; detached `'static` tasks cannot
    /// retain it.
    ///
    /// ```compile_fail
    /// use aizome_typestate::Generation;
    /// enum Scan {}
    /// let ticket = Generation::<Scan>::with(|mut scans| scans.issue());
    /// ```
    #[inline]
    pub fn with<R>(run: impl for<'id> FnOnce(Generation<'id, K>) -> R) -> R {
        run(Generation { latest: 0, brand: PhantomData })
    }

    /// Runs an asynchronous owner with a new issuer. The issuer and its
    /// tickets can be held across `.await` inside the async closure. As with
    /// [`with`](Self::with), its return value cannot contain the brand.
    /// No executor or allocation is needed by this method.
    ///
    /// ```
    /// use aizome_typestate::{Answer, Generation, Ticket};
    /// enum Scan {}
    /// struct Scanned<'id> { ticket: Ticket<'id, Scan>, disks: u32 }
    /// impl<'id> Answer<'id, Scan> for Scanned<'id> {
    ///     fn ticket(&self) -> Ticket<'id, Scan> { self.ticket }
    /// }
    /// async fn scan<'id>(ticket: Ticket<'id, Scan>) -> Scanned<'id> {
    ///     Scanned { ticket, disks: 2 }
    /// }
    /// async fn owner() -> u32 {
    ///     Generation::<Scan>::with_async(async |mut scans| {
    ///         let ticket = scans.issue();
    ///         let answer = scan(ticket).await;
    ///         scans.check_answer(answer).ok().unwrap().into_answer().disks
    ///     }).await
    /// }
    /// ```
    ///
    /// An asynchronous owner cannot return its ticket either:
    ///
    /// ```compile_fail
    /// use aizome_typestate::Generation;
    /// enum Scan {}
    /// async fn escape() {
    ///     let ticket = Generation::<Scan>::with_async(async |mut scans| scans.issue()).await;
    /// }
    /// ```
    #[inline]
    pub async fn with_async<R>(run: impl for<'id> AsyncFnOnce(Generation<'id, K>) -> R) -> R {
        run(Generation { latest: 0, brand: PhantomData }).await
    }
}

impl<'id, K> Generation<'id, K> {
    /// Starts a request. Every ticket issued before it is now stale.
    ///
    /// Panics if the request counter is exhausted. Numbers are never
    /// recycled, even in builds with overflow checks disabled.
    #[inline]
    pub fn issue(&mut self) -> Ticket<'id, K> {
        self.advance();
        Ticket { n: self.latest, brand: PhantomData }
    }

    /// Makes every outstanding ticket stale without starting a request (the
    /// request was abandoned). This is also valid before the first request.
    ///
    /// Panics if the request counter is exhausted, as [`issue`](Self::issue)
    /// does.
    #[inline]
    pub fn retire(&mut self) {
        self.advance();
    }

    #[inline]
    fn advance(&mut self) {
        self.latest = self.latest.checked_add(1).expect("request generation exhausted");
    }

    /// The proof that `ticket` is the latest request's, or `None` when a
    /// newer request (or a [`retire`](Self::retire)) superseded it.
    /// The proof records freshness at this check; apply the answer before
    /// issuing or retiring another request.
    #[inline]
    pub fn check(&self, ticket: Ticket<'id, K>) -> Option<Current<'id, K>> {
        (ticket.n == self.latest && ticket.n != 0).then_some(Current { ticket })
    }

    /// Whether `ticket` is the latest request's, for code that only reads.
    #[inline]
    pub fn is_current(&self, ticket: Ticket<'id, K>) -> bool {
        self.check(ticket).is_some()
    }

    /// The answer, proven fresh, or the answer back when a newer request
    /// superseded it. Prefer this to [`check`](Self::check): the proof and
    /// the answer travel together, so a transition can't be handed the proof
    /// of one answer with another answer.
    ///
    /// ```
    /// use aizome_typestate::{Answer, Generation, Ticket};
    /// enum Scan {}
    /// struct Scanned<'id> { ticket: Ticket<'id, Scan>, disks: u32 }
    /// impl<'id> Answer<'id, Scan> for Scanned<'id> {
    ///     fn ticket(&self) -> Ticket<'id, Scan> { self.ticket }
    /// }
    /// Generation::<Scan>::with(|mut scans| {
    ///     let old = scans.issue();
    ///     let new = scans.issue();
    ///     assert!(scans.check_answer(Scanned { ticket: old, disks: 1 }).is_err());
    ///     let fresh = scans.check_answer(Scanned { ticket: new, disks: 2 }).ok().unwrap();
    ///     assert_eq!(fresh.answer().disks, 2);
    /// });
    /// ```
    ///
    /// Answers from another issuer cannot be checked here:
    ///
    /// ```compile_fail
    /// use aizome_typestate::{Answer, Generation, Ticket};
    /// enum Scan {}
    /// struct Scanned<'id> { ticket: Ticket<'id, Scan>, disks: u32 }
    /// impl<'id> Answer<'id, Scan> for Scanned<'id> {
    ///     fn ticket(&self) -> Ticket<'id, Scan> { self.ticket }
    /// }
    /// Generation::<Scan>::with(|mut scans| {
    ///     let ticket = scans.issue();
    ///     Generation::<Scan>::with(|mut other| {
    ///         let _ = other.issue();
    ///         let _ = other.check_answer(Scanned { ticket, disks: 2 });
    ///     });
    /// });
    /// ```
    #[inline]
    pub fn check_answer<A: Answer<'id, K>>(&self, answer: A) -> Result<Fresh<'id, K, A>, A> {
        match self.check(answer.ticket()) {
            Some(current) => Ok(Fresh { current, answer }),
            None => Err(answer),
        }
    }
}

/// An answer that names the request it answers, including its issuer's brand.
pub trait Answer<'id, K> {
    fn ticket(&self) -> Ticket<'id, K>;
}

/// An answer proven to belong to the latest request at the time it was
/// checked: only [`Generation::check_answer`] makes one.
///
/// ```compile_fail,E0451
/// use aizome_typestate::{Current, Fresh};
/// enum Scan {}
/// fn forge<'id>(current: Current<'id, Scan>, answer: u32) -> Fresh<'id, Scan, u32> {
///     Fresh { current, answer }
/// }
/// ```
#[must_use = "a Fresh answer is for the transition that applies it"]
pub struct Fresh<'id, K, A> {
    current: Current<'id, K>,
    answer: A,
}

impl<'id, K, A> Fresh<'id, K, A> {
    #[inline]
    pub fn answer(&self) -> &A {
        &self.answer
    }

    /// The answer, spending the proof.
    #[inline]
    pub fn into_answer(self) -> A {
        self.answer
    }

    /// The proof that came with it.
    #[inline]
    pub fn current(&self) -> &Current<'id, K> {
        &self.current
    }
}

impl<K, A: fmt::Debug> fmt::Debug for Fresh<'_, K, A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fresh").field("ticket", &self.current.ticket.n).field("answer", &self.answer).finish()
    }
}

impl<K> fmt::Debug for Generation<'_, K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Generation").field(&self.latest).finish()
    }
}

/// Names one request from one issuer. Send it with the request and back with
/// the answer, within the issuer's [`Generation::with`] or
/// [`Generation::with_async`] scope.
pub struct Ticket<'id, K> {
    n: u64,
    brand: Brand<'id, K>,
}

impl<K> Clone for Ticket<'_, K> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}
impl<K> Copy for Ticket<'_, K> {}
impl<K> PartialEq for Ticket<'_, K> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.n == other.n
    }
}
impl<K> Eq for Ticket<'_, K> {}
impl<K> core::hash::Hash for Ticket<'_, K> {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.n.hash(state);
    }
}
impl<K> fmt::Debug for Ticket<'_, K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Ticket").field(&self.n).finish()
    }
}

/// Proof that an answer belongs to the latest request at the time it was
/// checked: only [`Generation::check`] makes one. A transition that applies
/// an answer takes it by value, so applying an answer without the check
/// doesn't compile:
///
/// ```compile_fail,E0451
/// use aizome_typestate::{Current, Ticket};
/// enum Scan {}
/// fn forge<'id>(ticket: Ticket<'id, Scan>) -> Current<'id, Scan> {
///     Current { ticket }
/// }
/// ```
#[must_use = "a Current proves an answer is fresh only for the transition that takes it"]
pub struct Current<'id, K> {
    ticket: Ticket<'id, K>,
}

impl<'id, K> Current<'id, K> {
    /// The ticket that checked current.
    #[inline]
    pub fn ticket(&self) -> Ticket<'id, K> {
        self.ticket
    }
}

impl<K> fmt::Debug for Current<'_, K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Current").field(&self.ticket.n).finish()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    enum A {}

    #[test]
    fn a_fresh_generation_has_no_current_ticket() {
        Generation::<A>::with(|mut g| {
            let forged_zero = Ticket { n: 0, brand: PhantomData };
            assert!(g.check(forged_zero).is_none());
            let t = g.issue();
            assert!(g.is_current(t));
        });
    }

    #[test]
    fn retire_makes_the_latest_stale() {
        Generation::<A>::with(|mut g| {
            let t = g.issue();
            g.retire();
            assert!(g.check(t).is_none());
            let u = g.issue();
            assert!(g.check(u).is_some());
            assert!(g.check(t).is_none());
        });
    }

    #[test]
    fn retire_before_the_first_issue() {
        Generation::<A>::with(|mut g| {
            g.retire();
            g.retire();
            let t = g.issue();
            assert!(g.check(t).is_some());
            g.retire();
            assert!(g.check(t).is_none());
        });
    }

    #[test]
    fn exhausted_issue_does_not_recycle_a_ticket() {
        Generation::<A>::with(|mut g| {
            let old = g.issue();
            g.latest = u64::MAX;
            assert!(catch_unwind(AssertUnwindSafe(|| g.issue())).is_err());
            assert_eq!(g.latest, u64::MAX);
            assert!(g.check(old).is_none());
        });
    }

    #[test]
    fn exhausted_retire_does_not_recycle_a_ticket() {
        Generation::<A>::with(|mut g| {
            let old = g.issue();
            g.latest = u64::MAX;
            assert!(catch_unwind(AssertUnwindSafe(|| g.retire())).is_err());
            assert_eq!(g.latest, u64::MAX);
            assert!(g.check(old).is_none());
        });
    }

    #[test]
    fn branding_adds_no_storage() {
        assert_eq!(core::mem::size_of::<Generation<'_, A>>(), core::mem::size_of::<u64>());
        assert_eq!(core::mem::size_of::<Ticket<'_, A>>(), core::mem::size_of::<u64>());
    }

    #[test]
    fn an_async_owner_can_keep_its_brand_across_suspension() {
        use core::future::Future;
        use core::pin::pin;
        use core::task::{Context, Poll, Waker};

        // The whole owner can itself be a detached task: only its branded
        // requests must remain within it.
        fn send_static<F: Future + Send + 'static>(future: F) -> F {
            future
        }

        let mut owner = pin!(send_static(Generation::<A>::with_async(async |mut g| {
            let old = g.issue();
            let ticket = g.issue();
            let mut waiting = true;
            let returned = core::future::poll_fn(|cx| {
                if core::mem::take(&mut waiting) {
                    cx.waker().wake_by_ref();
                    Poll::Pending
                } else {
                    Poll::Ready(ticket)
                }
            })
            .await;
            assert!(g.check(old).is_none());
            g.check(returned).is_some()
        })));
        assert_eq!(owner.as_mut().poll(&mut Context::from_waker(Waker::noop())), Poll::Pending);
        assert_eq!(owner.as_mut().poll(&mut Context::from_waker(Waker::noop())), Poll::Ready(true));
    }
}
