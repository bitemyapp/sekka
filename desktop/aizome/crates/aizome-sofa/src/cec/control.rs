//! One open adapter, from the first valid HDMI connection to close.
//! The logical address configuration belongs to the adapter, so closing
//! our fd alone would leave the next application with our settings.

use std::io;

use super::*;

const EXCLUSIVE: u32 = CEC_MODE_EXCL_INITIATOR | CEC_MODE_EXCL_FOLLOWER;

// Linux may still be assigning addresses after hotplug or on a quick
// exit. Wait briefly on the worker, without holding up shutdown forever.
fn retry_busy<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match attempt() {
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            result => return result,
        }
    }
}

// Linux assigns the addresses and mask asynchronously and can change them
// on every reconnect. Compare and reapply only the configuration inputs.
fn settings(mut addrs: CecLogAddrs) -> CecLogAddrs {
    if addrs.num_log_addrs == 0 {
        return CecLogAddrs::default();
    }
    addrs.log_addr = [0; CEC_MAX_LOG_ADDRS];
    addrs.log_addr_mask = 0;
    addrs.flags &= !CEC_LOG_ADDRS_FL_CONFIG_FAILED;
    addrs
}

pub(super) trait Device {
    fn mode(&self, mode: u32) -> io::Result<()>;
    fn read(&self) -> io::Result<CecLogAddrs>;
    fn write(&self, config: CecLogAddrs) -> io::Result<CecLogAddrs>;
}

impl Device for OwnedFd {
    fn mode(&self, mode: u32) -> io::Result<()> {
        // SAFETY: CEC_S_MODE reads a u32 mode bitmask.
        if unsafe { libc::ioctl(self.as_raw_fd(), CEC_S_MODE as _, &mode) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn read(&self) -> io::Result<CecLogAddrs> {
        let mut addrs = CecLogAddrs::default();
        // SAFETY: CEC_ADAP_G_LOG_ADDRS fills struct cec_log_addrs.
        if unsafe { libc::ioctl(self.as_raw_fd(), CEC_ADAP_G_LOG_ADDRS as _, &mut addrs) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(addrs)
    }

    fn write(&self, mut config: CecLogAddrs) -> io::Result<CecLogAddrs> {
        // SAFETY: CEC_ADAP_S_LOG_ADDRS reads and updates struct cec_log_addrs.
        if unsafe { libc::ioctl(self.as_raw_fd(), CEC_ADAP_S_LOG_ADDRS as _, &mut config) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(config)
    }
}

struct Session {
    original: CecLogAddrs,
    applied: CecLogAddrs,
}

pub(super) struct Control<D: Device = OwnedFd> {
    pub(super) fd: D,
    osd_name: String,
    session: Option<Session>,
}

impl<D: Device> Control<D> {
    pub(super) fn new(fd: D, osd_name: impl Into<String>) -> Self {
        Self { fd, osd_name: osd_name.into(), session: None }
    }

    /// Called on a valid physical address, including after an HDMI reconnect.
    pub(super) fn refresh(&mut self, configurable: bool) -> io::Result<Option<u8>> {
        let current = if let Some(session) = &self.session {
            let current = self.fd.read()?;
            if settings(current) != session.applied {
                // A newer configuration wins. Don't reclaim it on our own
                // queued clear/claim events or put back a stale snapshot.
                self.session = None;
                return Err(io::Error::other("The TV control setup changed"));
            }
            current
        } else {
            self.acquire(configurable)?
        };
        if current.flags & CEC_LOG_ADDRS_FL_CONFIG_FAILED != 0 {
            return Err(io::Error::other("Could not claim a TV control address"));
        }
        // A zero mask is normal until the kernel finishes claiming the address.
        Ok(log_addr_from(&current, current.log_addr_mask))
    }

    fn acquire(&mut self, configurable: bool) -> io::Result<CecLogAddrs> {
        // Keep other clients out of the read/clear/set sequence. A client
        // that already holds exclusive access gets to keep it.
        self.fd.mode(EXCLUSIVE)?;
        let current = self.fd.read()?;
        let original = settings(current);
        let playback = playback_log_addrs(CEC_OP_CEC_VERSION_2_0, &self.osd_name);
        let reuse = !configurable
            || (current.flags & CEC_LOG_ADDRS_FL_CONFIG_FAILED == 0
                && (original == playback || original == playback_log_addrs(CEC_OP_CEC_VERSION_1_4, &self.osd_name)));
        let applied = if reuse {
            if current.num_log_addrs == 0 {
                return Err(io::Error::other("This adapter has no TV control address"));
            }
            current
        } else {
            if original.num_log_addrs != 0 {
                retry_busy(|| {
                    if settings(self.fd.read()?) != original {
                        return Err(io::Error::other("The TV control setup changed"));
                    }
                    self.fd.write(CecLogAddrs::default())
                })?;
            }
            let mut requested = playback;
            let mut result = self.fd.write(requested);
            if matches!(&result, Err(e) if e.raw_os_error() == Some(libc::EINVAL))
                && self.fd.read().is_ok_and(|c| c.num_log_addrs == 0)
            {
                requested = playback_log_addrs(CEC_OP_CEC_VERSION_1_4, &self.osd_name);
                result = self.fd.write(requested);
            }
            match result {
                Ok(applied) => applied,
                Err(err) => {
                    // A failed enable can still leave the request installed.
                    // We still hold both exclusive modes here.
                    if let Err(e) = self.restore(&Session { original, applied: requested }, true) {
                        log::warn!("cec ({}): could not roll back HDMI-CEC setup: {e}", self.osd_name);
                    }
                    return Err(err);
                }
            }
        };
        self.session = Some(Session { original, applied: settings(applied) });
        // Keep remote buttons exclusive, but let the HDMI address manager
        // update a USB bridge's physical address when the display changes.
        self.fd.mode(CEC_MODE_INITIATOR | CEC_MODE_EXCL_FOLLOWER)?;
        Ok(applied)
    }

    fn restore(&self, session: &Session, rollback: bool) -> io::Result<()> {
        if !rollback && session.applied == session.original {
            return Ok(());
        }
        let cleared = retry_busy(|| {
            self.fd.mode(EXCLUSIVE)?;
            let current = settings(self.fd.read()?);
            if current == session.applied {
                self.fd.write(CecLogAddrs::default())?;
                return Ok(true);
            }
            // Only our own unsuccessful takeover can leave an empty
            // configuration that we should fill. Respect a later clear.
            Ok(rollback && current.num_log_addrs == 0)
        })?;
        if cleared && session.original.num_log_addrs != 0 {
            self.fd.write(session.original)?;
        }
        Ok(())
    }
}

impl<D: Device> Drop for Control<D> {
    fn drop(&mut self) {
        if let Some(session) = &self.session
            && let Err(err) = self.restore(session, false)
        {
            log::warn!("cec ({}): could not restore HDMI-CEC settings: {err}", self.osd_name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    // The driver keeps the configuration after the file handle goes away.
    // Address assignment is a separate step, as with O_NONBLOCK.
    #[derive(Default)]
    struct Bus {
        current: Cell<CecLogAddrs>,
        mode: Cell<u32>,
        busy: Cell<bool>,
        read_error: Cell<bool>,
        writes: RefCell<Vec<CecLogAddrs>>,
        fail_clear: Cell<Option<i32>>,
        fail_set: Cell<Option<i32>>,
    }

    impl Device for &Bus {
        fn mode(&self, mode: u32) -> io::Result<()> {
            if self.busy.take() {
                return Err(io::Error::from_raw_os_error(libc::EBUSY));
            }
            self.mode.set(mode);
            Ok(())
        }

        fn read(&self) -> io::Result<CecLogAddrs> {
            if self.read_error.get() {
                return Err(io::Error::from_raw_os_error(libc::EIO));
            }
            Ok(self.current.get())
        }

        fn write(&self, config: CecLogAddrs) -> io::Result<CecLogAddrs> {
            assert_eq!(self.mode.get(), EXCLUSIVE);
            self.writes.borrow_mut().push(config);
            if config.num_log_addrs == 0 {
                if let Some(errno) = self.fail_clear.take() {
                    return Err(io::Error::from_raw_os_error(errno));
                }
            } else {
                assert_eq!(self.current.get().num_log_addrs, 0, "must clear before setting");
                if let Some(errno) = self.fail_set.take() {
                    if errno == libc::EIO {
                        // Failure enabling the hardware after installing the request.
                        self.current.set(config);
                    }
                    return Err(io::Error::from_raw_os_error(errno));
                }
            }
            self.current.set(config);
            Ok(config)
        }
    }

    fn player() -> CecLogAddrs {
        let mut previous = playback_log_addrs(CEC_OP_CEC_VERSION_2_0, "Player");
        previous.vendor_id = 0x12_34_56;
        previous.flags |= CEC_LOG_ADDRS_FL_ALLOW_RC_PASSTHRU;
        previous.log_addr[0] = 8;
        previous.log_addr_mask = 1 << 8;
        previous
    }

    #[test]
    fn close_restores_the_first_snapshot_even_after_reconnecting() {
        let bus = Bus::default();
        bus.current.set(player());
        let mut control = Control::new(&bus, CHANOMA_OSD_NAME);
        assert_eq!(control.refresh(true).unwrap(), None);
        let ours = playback_log_addrs(CEC_OP_CEC_VERSION_2_0, CHANOMA_OSD_NAME);
        assert_eq!(bus.current.get(), ours);
        assert_eq!(bus.mode.get(), CEC_MODE_INITIATOR | CEC_MODE_EXCL_FOLLOWER);
        for address in [4, 8] {
            bus.current.set(ours);
            assert_eq!(control.refresh(true).unwrap(), None);
            let mut assigned = ours;
            assigned.log_addr[0] = address;
            assigned.log_addr_mask = 1 << address;
            bus.current.set(assigned);
            assert_eq!(control.refresh(true).unwrap(), Some(address));
        }
        assert_eq!(bus.writes.borrow().len(), 2, "no repeated claims on state changes");
        drop(control);
        assert_eq!(bus.current.get(), settings(player()));
    }

    #[test]
    fn close_leaves_an_empty_adapter_empty_and_retries_a_pending_claim() {
        let bus = Bus::default();
        let mut control = Control::new(&bus, CHANOMA_OSD_NAME);
        control.refresh(true).unwrap();
        bus.fail_clear.set(Some(libc::EBUSY));
        drop(control);
        assert_eq!(bus.current.get(), CecLogAddrs::default());
    }

    #[test]
    fn another_setup_wins_even_with_the_same_name_or_a_cleared_adapter() {
        for external in [
            CecLogAddrs::default(),
            CecLogAddrs { vendor_id: 7, ..playback_log_addrs(CEC_OP_CEC_VERSION_2_0, CHANOMA_OSD_NAME) },
        ] {
            let bus = Bus::default();
            bus.current.set(player());
            let mut control = Control::new(&bus, CHANOMA_OSD_NAME);
            control.refresh(true).unwrap();
            bus.current.set(external);
            drop(control);
            assert_eq!(bus.current.get(), external);
            assert_eq!(bus.writes.borrow().len(), 2);
        }
    }

    #[test]
    fn temporary_contention_during_reconnect_and_close_keeps_the_snapshot() {
        let bus = Bus::default();
        bus.current.set(player());
        // HDMI reconnected and Linux is reclaiming the old setup.
        bus.fail_clear.set(Some(libc::EBUSY));
        let mut control = Control::new(&bus, CHANOMA_OSD_NAME);
        assert_eq!(control.refresh(true).unwrap(), None);
        // Another initiator holds the adapter briefly at shutdown.
        bus.busy.set(true);
        drop(control);
        assert_eq!(bus.current.get(), settings(player()));
    }

    #[test]
    fn a_changed_configuration_stops_remote_input_until_a_retry() {
        let bus = Bus::default();
        let mut control = Control::new(&bus, CHANOMA_OSD_NAME);
        control.refresh(true).unwrap();
        bus.current.set(player());
        assert!(control.refresh(true).is_err());
        drop(control);
        assert_eq!(bus.current.get(), player());
    }

    #[test]
    fn failed_takeover_rolls_back_even_if_the_driver_changed_before_returning_an_error() {
        for errno in [libc::EIO, libc::ENOSPC] {
            let bus = Bus::default();
            bus.current.set(player());
            bus.fail_set.set(Some(errno));
            let mut control = Control::new(&bus, CHANOMA_OSD_NAME);
            assert!(control.refresh(true).is_err());
            assert_eq!(bus.current.get(), settings(player()));
            drop(control);
            let mut retry = Control::new(&bus, CHANOMA_OSD_NAME);
            retry.refresh(true).unwrap();
            assert_eq!(bus.current.get(), playback_log_addrs(CEC_OP_CEC_VERSION_2_0, CHANOMA_OSD_NAME));
            drop(retry);
            assert_eq!(bus.current.get(), settings(player()));
        }
    }

    #[test]
    fn async_failure_restores_the_original_after_a_version_fallback() {
        let bus = Bus::default();
        bus.current.set(player());
        bus.fail_set.set(Some(libc::EINVAL));
        let mut control = Control::new(&bus, CHANOMA_OSD_NAME);
        assert_eq!(control.refresh(true).unwrap(), None);
        let mut failed = bus.current.get();
        assert_eq!(failed.cec_version, CEC_OP_CEC_VERSION_1_4);
        failed.flags |= CEC_LOG_ADDRS_FL_CONFIG_FAILED;
        bus.current.set(failed);
        assert!(control.refresh(true).is_err());
        drop(control);
        assert_eq!(bus.current.get(), settings(player()));
    }

    #[test]
    fn inaccessible_or_fixed_configurations_are_never_replaced() {
        let bus = Bus::default();
        bus.current.set(player());
        bus.busy.set(true);
        assert!(Control::new(&bus, CHANOMA_OSD_NAME).refresh(true).is_err());
        bus.busy.set(false);
        bus.read_error.set(true);
        assert!(Control::new(&bus, CHANOMA_OSD_NAME).refresh(true).is_err());
        bus.read_error.set(false);
        assert_eq!(Control::new(&bus, CHANOMA_OSD_NAME).refresh(false).unwrap(), Some(8));
        assert!(bus.writes.borrow().is_empty());
        bus.fail_clear.set(Some(libc::EIO));
        assert!(Control::new(&bus, CHANOMA_OSD_NAME).refresh(true).is_err());
        assert_eq!(bus.current.get(), player());
        assert_eq!(bus.writes.borrow().len(), 1);
    }

    #[test]
    fn greeter_to_chanoma_handoff_restores_cleanly_between_owners() {
        let bus = Bus::default();
        let mut greeter = Control::new(&bus, GREETER_OSD_NAME);
        greeter.refresh(true).unwrap();
        assert_eq!(cstr_field(&bus.current.get().osd_name), GREETER_OSD_NAME);
        drop(greeter);
        assert_eq!(bus.current.get(), CecLogAddrs::default());

        let mut chanoma = Control::new(&bus, CHANOMA_OSD_NAME);
        chanoma.refresh(true).unwrap();
        assert_eq!(cstr_field(&bus.current.get().osd_name), CHANOMA_OSD_NAME);
        drop(chanoma);
        assert_eq!(bus.current.get(), CecLogAddrs::default());
    }
}
