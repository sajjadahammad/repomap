//! Turns termination signals into a flag while a patch is in flight, so that
//! `verify` can stop the check and roll back instead of dying half way.

#[cfg(unix)]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};

    const SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];
    static RECEIVED: AtomicBool = AtomicBool::new(false);

    extern "C" fn on_signal(_: libc::c_int) {
        // The only thing done here, as little else is async-signal-safe.
        RECEIVED.store(true, Ordering::SeqCst);
    }

    pub struct Guard {
        previous: Vec<(libc::c_int, libc::sigaction)>,
    }

    impl Guard {
        pub fn install() -> Self {
            let mut previous = Vec::new();
            for signal in SIGNALS {
                // SAFETY: both structs are plain data that sigaction reads or
                // fills in, and the handler only touches an atomic.
                unsafe {
                    let mut old: libc::sigaction = std::mem::zeroed();
                    if libc::sigaction(signal, std::ptr::null(), &mut old) != 0
                        // Respect `nohup` and similar.
                        || old.sa_sigaction == libc::SIG_IGN
                    {
                        continue;
                    }
                    let mut new: libc::sigaction = std::mem::zeroed();
                    let handler: extern "C" fn(libc::c_int) = on_signal;
                    new.sa_sigaction = handler as libc::sighandler_t;
                    new.sa_flags = libc::SA_RESTART;
                    libc::sigemptyset(&mut new.sa_mask);
                    if libc::sigaction(signal, &new, std::ptr::null_mut()) == 0 {
                        previous.push((signal, old));
                    }
                }
            }
            Self { previous }
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            for (signal, old) in &self.previous {
                // SAFETY: restores a disposition sigaction itself returned.
                unsafe {
                    libc::sigaction(*signal, old, std::ptr::null_mut());
                }
            }
        }
    }

    pub fn received() -> bool {
        RECEIVED.load(Ordering::SeqCst)
    }
}

#[cfg(not(unix))]
mod imp {
    pub struct Guard;

    impl Guard {
        pub fn install() -> Self {
            Self
        }
    }

    pub fn received() -> bool {
        false
    }
}

/// Defers signals until dropped.
pub use imp::Guard;
/// Whether a signal has arrived under any guard. Never reset: the process was
/// asked to stop, and should do so once it has cleaned up.
pub use imp::received;
