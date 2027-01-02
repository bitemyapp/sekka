//! Weak backend identity survives both handle cloning and backend destruction.

macro_rules! check_backend_identity {
    ($name:ident, $backend:path) => {
        #[test]
        fn $name() {
            use $backend as server;
            let first = server::Backend::<()>::new().unwrap();
            let second = server::Backend::<()>::new().unwrap();
            let strong = first.handle();
            let weak = strong.downgrade();
            let cloned = weak.clone();
            let same = first.handle().downgrade();
            let other = second.handle().downgrade();
            assert!(weak.same_backend(&cloned));
            assert!(weak.same_backend(&same));
            assert!(!weak.same_backend(&other));
            assert!(!other.same_backend(&weak));

            // Dropping a Backend leaves an independently retained Handle live.
            drop(first);
            assert!(weak.upgrade().is_some());
            assert!(weak.same_backend(&same));
            drop(strong);
            assert!(weak.upgrade().is_none());
            assert!(weak.same_backend(&cloned));
            assert!(weak.same_backend(&same));
            assert!(!weak.same_backend(&other));
            drop(second);
            assert!(other.upgrade().is_none());
            assert!(!weak.same_backend(&other));
        }
    };
}

check_backend_identity!(rust_backend_identity, wayland_backend::rs::server);
#[cfg(feature = "server_system")]
check_backend_identity!(system_backend_identity, wayland_backend::sys::server);
