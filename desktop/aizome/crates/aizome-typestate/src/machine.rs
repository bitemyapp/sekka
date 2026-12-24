//! The borrowed-context machine: [`machine!`](crate::machine).

/// Declares a typestate machine whose states borrow one shared context.
///
/// ```
/// aizome_typestate::machine! {
///     /// A pending line wrap over a cursor.
///     pub struct Wrap over Cursor {
///         /// Where the machine is: its state and that state's data.
///         #[derive(Debug, Clone, Copy, PartialEq, Eq)]
///         stored(Copy) WrapState;
///         /// The machine's typed state, holding the cursor.
///         typed WrapAny;
///         states {
///             Normal,
///             Pending,
///         }
///         branches {
///             Ready = Normal | Pending;
///         }
///         with_typed(pub);
///     }
/// }
///
/// pub struct Cursor { col: u16, cols: u16 }
///
/// impl<'s> Normal<'s> {
///     /// Writes a cell; reaching the last column makes the wrap pending.
///     pub fn print(self) -> Ready<'s> {
///         self.ctx.col += 1;
///         if self.ctx.col + 1 == self.ctx.cols {
///             Ready::Pending(Pending::enter(self.ctx, ()))
///         } else {
///             Ready::Normal(self)
///         }
///     }
/// }
///
/// impl<'s> Pending<'s> {
///     /// Wraps to the next line, then writes the cell.
///     pub fn print(self) -> Ready<'s> {
///         self.ctx.col = 0;
///         Normal::enter(self.ctx, ()).print()
///     }
/// }
///
/// let mut wrap = Wrap::new(Cursor { col: 0, cols: 3 });
/// for _ in 0..2 {
///     wrap.with_typed((), |state| {
///         let next = match state {
///             WrapAny::Normal(s) => s.print().into(),
///             WrapAny::Pending(s) => s.print().into(),
///         };
///         (next, ())
///     });
/// }
/// assert_eq!(wrap.read(None, |state| Some(*state)), Some(WrapState::Pending(())));
/// ```
///
/// It declares, in the module that invokes it:
///
/// - **One struct per state**, `State<'s> { ctx: &'s mut Context, data: Data }`.
///   A state without data has `data: ()`. Its fields are private to the
///   module, so only the module's transitions make states:
///   `State::enter(ctx, data)` (private). Write the transitions as methods
///   that take `self` and return the next state or a branch.
/// - **The stored state** (`stored`): an enum with one variant per state
///   carrying that state's data. A machine whose states carry no data stores
///   one byte. Write `stored(Copy) Name;` when it derives `Copy`: `with_typed`
///   then copies it instead of taking it out while the typed state runs, one
///   store fewer per event.
/// - **Interruption.** A transition that panics part-way leaves the machine
///   in no state: the one it was given went with the panic, and the one it
///   was moving to was never handed back. That is not a variant of the stored
///   or typed state, so no pattern can leave it out. It is an argument of the
///   two ways into a machine instead: `read(interrupted, live)` and
///   `with_typed(interrupted, f)` both take what an interrupted machine
///   answers, and an interrupted machine runs no transition again.
///   `read_else` takes a closure for an answer that costs something to make.
/// - **The typed state** (`typed`): an enum with one variant per state
///   struct. Each state converts into it with `From`. `open(stored, ctx)` and
///   `close(self)` (both private) move between the stored and typed states.
/// - **The machine**, `struct Name { ctx, stored }`, starting in the first
///   state listed, which must carry no data. `new(ctx)` (with the machine's
///   visibility, or the one `new(pub(crate));` or `new(private);` gives),
///   `ctx()` and `read(interrupted, live)` (read-only; they and the stored enum take the
///   visibility `access(...)` gives, so a public machine can keep its
///   context and stored state crate-private), and `with_typed(interrupted, f)`: `f` gets the current typed
///   state and must hand back the state it ends in. Its `for<'s>` ties both
///   to this machine's context, so a state can't move between machines.
///   `with_typed` is private unless `with_typed(pub)` or another visibility
///   is given.
/// - **Branches**, if declared: `Ready = Normal | Pending;` declares
///   `enum Ready<'s> { Normal(Normal<'s>), Pending(Pending<'s>) }` for a
///   transition with more than one outcome, with `From<Ready>` for the typed
///   state.
///
/// Everything it declares is `#[inline]` or generic, so a machine compiles
/// only what it uses.
///
/// Keep state data small: a transition that returns `Result<Next, Self>`
/// carries the whole state in its error, and clippy's `result_large_err`
/// flags a large one. Box data that's large or rarely touched
/// (`Review(Box<ReviewData>)`).
///
/// Code outside the module can't make a state, open a stored state or set
/// the machine's state:
///
/// ```compile_fail,E0451
/// mod m {
///     aizome_typestate::machine! {
///         pub struct M over u8 { stored S; typed A; states { Idle, Armed } with_typed(pub); }
///     }
/// }
/// fn forge<'s>(ctx: &'s mut u8) -> m::Armed<'s> {
///     m::Armed { ctx, data: () }
/// }
/// ```
///
/// ```compile_fail,E0616
/// mod m {
///     aizome_typestate::machine! {
///         pub struct M over u8 { stored S; typed A; states { Idle, Armed } }
///     }
/// }
/// let mut machine = m::M::new(0);
/// machine.stored = None;
/// ```
///
/// A read can't leave out what an interrupted machine answers:
///
/// ```compile_fail,E0061
/// mod m {
///     aizome_typestate::machine! {
///         pub struct M over u8 { stored S; typed A; states { Idle, Armed } }
///     }
/// }
/// let machine = m::M::new(0);
/// let armed = machine.read(|state| matches!(state, m::S::Armed(())));
/// ```
///
/// and a state of one machine can't be handed back to another:
///
/// ```compile_fail
/// mod m {
///     aizome_typestate::machine! {
///         pub struct M over u8 { stored S; typed A; states { Idle, Armed } with_typed(pub); }
///     }
/// }
/// let mut a = m::M::new(0);
/// let mut b = m::M::new(0);
/// a.with_typed((), |sa| {
///     b.with_typed((), |_sb| (sa, ()));
///     unreachable!()
/// });
/// ```
#[macro_export]
macro_rules! machine {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident over $ctx:ty {
            $(#[$smeta:meta])*
            stored $(($copy:ident))? $stored:ident;
            $(#[$ameta:meta])*
            typed $any:ident;
            states { $($states:tt)* }
            $(branches { $($branches:tt)* })?
            $(access($($avis:tt)*);)?
            $(new($($nvis:tt)*);)?
            $(with_typed($($wvis:tt)*);)?
        }
    ) => {
        $crate::machine!(@norm
            [
                [$(#[$meta])*] [$vis] $name [$ctx]
                [$(#[$smeta])*] [$($copy)?] $stored [$(#[$ameta])*] $any
                [$($($branches)*)?] [$($($wvis)*)?]
                [$($($nvis)*)?] [$vis] [$($($avis)*)?]
            ]
            []
            $($states)*
        );
    };

    // Normalizes the states to `[attributes name data-type]`, `()` for none.
    (@norm $hdr:tt [$($done:tt)*] $(#[$m:meta])* $s:ident ($d:ty) $(, $($rest:tt)*)?) => {
        $crate::machine!(@norm $hdr [$($done)* [[$(#[$m])*] $s [$d]]] $($($rest)*)?);
    };
    (@norm $hdr:tt [$($done:tt)*] $(#[$m:meta])* $s:ident $(, $($rest:tt)*)?) => {
        $crate::machine!(@norm $hdr [$($done)* [[$(#[$m])*] $s [()]]] $($($rest)*)?);
    };
    (@norm $hdr:tt [$($done:tt)*]) => {
        $crate::machine!(@emit $hdr $($done)*);
    };

    (@emit
        [
            [$(#[$meta:meta])*] [$vis:vis] $name:ident [$ctx:ty]
            [$(#[$smeta:meta])*] [$($copy:ident)?] $stored:ident [$(#[$ameta:meta])*] $any:ident
            [$($bname:ident = $($bstate:ident)|+ ;)*] [$($wvis:tt)*]
            [$($nvis:tt)*] [$dvis:vis] [$($avis:tt)*]
        ]
        [[$(#[$fm:meta])*] $first:ident [$fd:ty]]
        $([[$(#[$m:meta])*] $s:ident [$d:ty]])*
    ) => {
        $crate::machine!(@state [$(#[$fm])*] [$vis] $first [$fd] [$ctx] $any);
        $( $crate::machine!(@state [$(#[$m])*] [$vis] $s [$d] [$ctx] $any); )*

        $crate::machine!(@item [$($avis)*] [$dvis] [$(#[$smeta])*]
            enum $stored {
                $first($fd),
                $( $s($d), )*
            }
        );

        $(#[$ameta])*
        $vis enum $any<'s> {
            $first($first<'s>),
            $( $s($s<'s>), )*
        }

        impl<'s> $any<'s> {
            /// The typed state for a stored one, holding the context.
            #[inline]
            #[allow(dead_code)]
            fn open(stored: $stored, ctx: &'s mut $ctx) -> Self {
                match stored {
                    $stored::$first(data) => $any::$first($first { ctx, data }),
                    $( $stored::$s(data) => $any::$s($s { ctx, data }), )*
                }
            }

            /// The stored state, releasing the context.
            #[inline]
            #[allow(dead_code)]
            fn close(self) -> $stored {
                match self {
                    $any::$first(state) => $stored::$first(state.data),
                    $( $any::$s(state) => $stored::$s(state.data), )*
                }
            }
        }

        $(#[$meta])*
        $vis struct $name {
            ctx: $ctx,
            stored: ::core::option::Option<$stored>,
        }

        impl $name {
            $crate::machine!(@item [$($nvis)*] [$dvis] [
                #[doc = "The machine in its first state."]
                #[inline]
                #[allow(dead_code)]
            ]
                fn new(ctx: $ctx) -> Self {
                    $name { ctx, stored: ::core::option::Option::Some($stored::$first(())) }
                }
            );

            $crate::machine!(@item [$($avis)*] [$dvis] [
                #[doc = "The shared context, read-only."]
                #[inline]
                #[allow(dead_code)]
            ]
                fn ctx(&self) -> &$ctx {
                    &self.ctx
                }
            );

            $crate::machine!(@item [$($avis)*] [$dvis] [
                #[doc = "What the current state means to the caller: `live`'s answer, or `interrupted` if a transition panicked part-way and left the machine in no state."]
                #[inline]
                #[allow(dead_code)]
            ]
                fn read<'a, R>(&'a self, interrupted: R, live: impl ::core::ops::FnOnce(&'a $stored) -> R) -> R {
                    match &self.stored {
                        ::core::option::Option::Some(state) => live(state),
                        ::core::option::Option::None => interrupted,
                    }
                }
            );

            $crate::machine!(@item [$($avis)*] [$dvis] [
                #[doc = "[`read`](Self::read), with the interrupted answer made only when it's the one needed: for an answer that costs something to make, such as a `String`."]
                #[inline]
                #[allow(dead_code)]
            ]
                fn read_else<'a, R>(
                    &'a self,
                    interrupted: impl ::core::ops::FnOnce() -> R,
                    live: impl ::core::ops::FnOnce(&'a $stored) -> R,
                ) -> R {
                    match &self.stored {
                        ::core::option::Option::Some(state) => live(state),
                        ::core::option::Option::None => interrupted(),
                    }
                }
            );

            /// Runs typed transitions on the current state. `f` must hand back
            /// the state it ends in: one reached from the state it was given,
            /// since nothing else can make a state of this machine.
            ///
            /// If `f` panics, the machine is left interrupted, for good: the
            /// state `f` was given went with the panic, and the one it was
            /// moving to was never handed back. An interrupted machine runs
            /// no `f`: the answer is `interrupted`.
            #[inline]
            #[allow(dead_code)]
            $($wvis)* fn with_typed<R>(&mut self, interrupted: R, f: impl for<'s> FnOnce($any<'s>) -> ($any<'s>, R)) -> R {
                $crate::machine!(@run [$($copy)?] self, interrupted, f, $any)
            }
        }

        $(
            #[allow(dead_code)]
            $vis enum $bname<'s> {
                $( $bstate($bstate<'s>), )+
            }

            impl<'s> ::core::convert::From<$bname<'s>> for $any<'s> {
                #[inline]
                fn from(branch: $bname<'s>) -> Self {
                    match branch {
                        $( $bname::$bstate(state) => $any::$bstate(state), )+
                    }
                }
            }
        )*
    };

    // An item with the visibility an option gave (`private` for none), or
    // the machine's when the option is absent.
    (@item [] [$dvis:vis] [$($attr:tt)*] $($item:tt)*) => {
        $($attr)* $dvis $($item)*
    };
    (@item [private] [$dvis:vis] [$($attr:tt)*] $($item:tt)*) => {
        $($attr)* $($item)*
    };
    (@item [$($v:tt)+] [$dvis:vis] [$($attr:tt)*] $($item:tt)*) => {
        $($attr)* $($v)+ $($item)*
    };

    // `with_typed`'s body. The state is taken out for the typed state to
    // run, which leaves the machine interrupted until a state is handed back.
    (@run [] $m:expr, $lost:expr, $f:expr, $any:ident) => {{
        let ::core::option::Option::Some(stored) = $m.stored.take() else {
            return $lost;
        };
        let (next, r) = $f($any::open(stored, &mut $m.ctx));
        $m.stored = ::core::option::Option::Some(next.close());
        r
    }};
    // A `Copy` state is copied out, so nothing is stored before the typed
    // state runs: the machine is marked interrupted only if it unwinds.
    (@run [Copy] $m:expr, $lost:expr, $f:expr, $any:ident) => {{
        let ::core::option::Option::Some(stored) = $m.stored else {
            return $lost;
        };
        let slot = $crate::Unsettled::new(&mut $m.stored, |slot| *slot = ::core::option::Option::None);
        let (next, r) = $f($any::open(stored, &mut $m.ctx));
        *slot.settle() = ::core::option::Option::Some(next.close());
        r
    }};

    (@state [$(#[$m:meta])*] [$vis:vis] $s:ident [$d:ty] [$ctx:ty] $any:ident) => {
        $(#[$m])*
        // A state that never reads the context or its data is fine.
        #[allow(dead_code)]
        $vis struct $s<'s> {
            ctx: &'s mut $ctx,
            data: $d,
        }

        impl<'s> $s<'s> {
            /// Enters this state (only the machine's module can).
            #[inline]
            #[allow(dead_code)]
            fn enter(ctx: &'s mut $ctx, data: $d) -> Self {
                $s { ctx, data }
            }
        }

        impl<'s> ::core::convert::From<$s<'s>> for $any<'s> {
            #[inline]
            fn from(state: $s<'s>) -> Self {
                $any::$s(state)
            }
        }
    };
}

#[cfg(test)]
mod tests {
    crate::machine! {
        struct Door over u32 {
            #[derive(Debug, PartialEq)]
            stored DoorState;
            typed DoorAny;
            states { Closed, Open(u8) }
        }
    }

    impl<'s> Closed<'s> {
        fn open(self, width: u8) -> Open<'s> {
            *self.ctx += 1;
            Open::enter(self.ctx, width)
        }
    }

    impl<'s> Open<'s> {
        fn close(self) -> Closed<'s> {
            Closed::enter(self.ctx, ())
        }
        fn width(&self) -> u8 {
            self.data
        }
    }

    #[test]
    fn data_moves_with_its_state() {
        let mut door = Door::new(0);
        let w = door.with_typed(0, |s| match s {
            DoorAny::Closed(c) => {
                let o = c.open(9);
                let w = o.width();
                (o.into(), w)
            }
            other => (other, 0),
        });
        assert_eq!(w, 9);
        assert_eq!(door.read(None, Some), Some(&DoorState::Open(9)));
        assert_eq!(*door.ctx(), 1);
        door.with_typed((), |s| match s {
            DoorAny::Open(o) => (o.close().into(), ()),
            other => (other, ()),
        });
        assert_eq!(door.read(None, Some), Some(&DoorState::Closed(())));
    }

    #[test]
    fn a_unit_machine_stores_one_byte() {
        crate::machine! {
            struct Lamp over () { stored LampState; typed LampAny; states { Off, On } }
        }
        assert_eq!(core::mem::size_of::<LampState>(), 1);
        assert_eq!(core::mem::size_of::<Lamp>(), 1);
    }
}

#[cfg(test)]
mod visibility {
    mod m {
        crate::machine! {
            pub struct Gate over u8 {
                stored GateState;
                typed GateAny;
                states { Shut, Ajar }
                new(private);
                with_typed(pub(crate));
            }
        }
        pub fn gate() -> Gate {
            Gate::new(3)
        }
    }

    #[test]
    fn a_private_constructor_still_builds_inside_the_module() {
        let g = m::gate();
        assert_eq!(*g.ctx(), 3);
    }
}

#[cfg(test)]
mod access {
    mod m {
        // The context and the stored state stay private to the module.
        struct Inner(u8);
        crate::machine! {
            pub struct Valve over Inner {
                stored ValveState;
                typed ValveAny;
                states { Closed, Open }
                access(private);
                new(private);
                with_typed(pub);
            }
        }
        pub fn valve() -> Valve {
            Valve::new(Inner(1))
        }
        pub fn level(v: &Valve) -> u8 {
            v.ctx().0
        }
    }

    #[test]
    fn a_public_machine_keeps_a_private_context() {
        assert_eq!(m::level(&m::valve()), 1);
    }
}

#[cfg(test)]
mod interrupted {
    extern crate std;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    // A state that is copied out, and one that is moved out.
    crate::machine! {
        struct Lamp over u32 {
            #[derive(Debug, Clone, Copy, PartialEq)]
            stored(Copy) LampState;
            typed LampAny;
            states { Off, On(u8) }
        }
    }
    crate::machine! {
        struct Tape over u32 {
            #[derive(Debug, PartialEq)]
            stored TapeState;
            typed TapeAny;
            states { Stopped, Playing(std::string::String) }
        }
    }

    impl<'s> Off<'s> {
        fn on(self, level: u8) -> On<'s> {
            *self.ctx += 1;
            On::enter(self.ctx, level)
        }
    }

    impl<'s> Stopped<'s> {
        fn play(self, track: &str) -> Playing<'s> {
            Playing::enter(self.ctx, track.into())
        }
    }

    #[test]
    fn a_copied_state_is_gone_after_a_panic_and_no_transition_runs_again() {
        let mut lamp = Lamp::new(0);
        let ran = lamp.with_typed(false, |s| match s {
            LampAny::Off(s) => (s.on(3).into(), true),
            on @ LampAny::On(_) => (on, true),
        });
        assert!(ran);
        assert_eq!(lamp.read(None, |s| Some(*s)), Some(LampState::On(3)));
        assert!(catch_unwind(AssertUnwindSafe(|| lamp.with_typed((), |_| panic!("a bug")))).is_err());
        assert_eq!(lamp.read(None, |s| Some(*s)), None);
        let ran = lamp.with_typed(false, |s| (s, true));
        assert!(!ran);
        assert_eq!(lamp.read(None, |s| Some(*s)), None);
        // What the transitions before it did to the context stays done.
        assert_eq!(*lamp.ctx(), 1);
    }

    #[test]
    fn a_moved_state_is_gone_after_a_panic_and_no_transition_runs_again() {
        let mut tape = Tape::new(0);
        tape.with_typed((), |s| match s {
            TapeAny::Stopped(s) => (s.play("a").into(), ()),
            playing @ TapeAny::Playing(_) => (playing, ()),
        });
        assert_eq!(tape.read(None, Some), Some(&TapeState::Playing("a".into())));
        assert!(catch_unwind(AssertUnwindSafe(|| tape.with_typed((), |_| panic!("a bug")))).is_err());
        assert_eq!(tape.read(None, Some), None);
        let ran = tape.with_typed(false, |s| (s, true));
        assert!(!ran);
        assert_eq!(tape.read(None, Some), None);
    }

    #[test]
    fn a_machine_is_no_larger_for_it() {
        assert_eq!(core::mem::size_of::<Lamp>(), core::mem::size_of::<(u32, LampState)>());
        assert_eq!(core::mem::size_of::<Tape>(), core::mem::size_of::<(u32, TapeState)>());
    }
}
