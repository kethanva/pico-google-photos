//! Switching the panel off and on for the schedule.
//!
//! Two mechanisms, because which one works depends on the video driver:
//!
//! * `vcgencmd display_power` talks to the firmware display stack. It works
//!   with fkms (`vc4-fkms-v3d`) and the legacy stack, and does nothing under
//!   full KMS (`vc4-kms-v3d`, the Bookworm default).
//! * Console blanking (`TIOCLINUX` / `TIOCL_BLANKSCREEN`, what
//!   `setterm --blank force` does). Under KMS the console is a DRM fbdev
//!   client, and blanking it commits the CRTC as inactive: the HDMI signal
//!   stops and the panel goes to standby. It only takes effect while no
//!   compositor holds the display, which is the case off-hours because the
//!   session is stopped then. The kernel allows it on the caller's own
//!   controlling terminal without privileges; the systemd unit makes
//!   /dev/tty7 (our stdin) exactly that via `StandardInput=tty`.

use crate::config::PowerMethod;
use log::{info, warn};

/// Remembers the last requested panel state so the mechanisms run (and log)
/// only on transitions, not once a minute all night.
pub struct Display {
    method:     PowerMethod,
    on:         Option<bool>,
    /// Cleared after the first console failure (stdin is not our VT, no
    /// permission…) so the same warning is not repeated every minute.
    console_ok: bool,
}

impl Display {
    pub fn new(method: PowerMethod) -> Self {
        Self { method, on: None, console_ok: true }
    }

    /// Returns true if this call changed the state.
    pub async fn set(&mut self, on: bool) -> bool {
        if self.on == Some(on) {
            return false;
        }
        // Off: blank the console first, then the firmware. On: the reverse.
        if !on {
            self.console(false);
        }
        if self.method.uses_vcgencmd() {
            vcgencmd(on).await;
        }
        if on {
            self.console(true);
        }
        self.on = Some(on);
        true
    }

    /// Call periodically while off. When Cage exits, seatd switches the VT
    /// back to text mode, and the kernel unblanks the console on that switch;
    /// a blank requested before then is lost. Re-blanking is one ioctl, and a
    /// no-op if the console is still blank.
    pub fn hold_off(&mut self) {
        if self.on == Some(false) {
            self.console_quiet(false);
        }
    }

    /// On exit, turn the panel back on if the schedule had turned it off.
    pub async fn restore(&mut self) {
        if self.on == Some(false) {
            self.set(true).await;
        }
    }

    fn console(&mut self, on: bool) {
        if self.console_quiet(on) {
            info!("console {}", if on { "unblanked" } else { "blanked" });
        }
    }

    /// Returns true if the console was (un)blanked.
    fn console_quiet(&mut self, on: bool) -> bool {
        if !self.method.uses_console() || !self.console_ok {
            return false;
        }
        let result = console_blank(!on);
        self.note_console(result)
    }

    fn note_console(&mut self, result: std::io::Result<()>) -> bool {
        match result {
            Ok(()) => true,
            Err(e) => {
                self.console_ok = false;
                warn!(
                    "console blanking unavailable ({e}); it needs the kiosk VT as \
                     controlling terminal (StandardInput=tty in the unit). \
                     Set [display] power_method to silence this."
                );
                false
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn console_blank(blank: bool) -> std::io::Result<()> {
    use nix::libc;
    // From <linux/tiocl.h>.
    const TIOCL_UNBLANKSCREEN: u8 = 4;
    const TIOCL_BLANKSCREEN: u8 = 14;

    // TIOCLINUX reads its subcommand from the first byte of the buffer.
    let mut arg = [if blank { TIOCL_BLANKSCREEN } else { TIOCL_UNBLANKSCREEN }];
    // SAFETY: `arg` is a valid, writable buffer for the duration of the call,
    // and these subcommands read only its first byte. A closed or non-tty fd 0
    // just makes the call fail with an errno.
    let rc = unsafe { libc::ioctl(libc::STDIN_FILENO, libc::TIOCLINUX, arg.as_mut_ptr()) };
    if rc < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(target_os = "linux"))]
fn console_blank(_blank: bool) -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "not Linux"))
}

/// Best effort: failures are logged, never fatal.
async fn vcgencmd(on: bool) {
    #[cfg(target_os = "linux")]
    {
        use std::time::Duration;

        let val = if on { "1" } else { "0" };
        let mut cmd = tokio::process::Command::new("vcgencmd");
        cmd.args(["display_power", val]).kill_on_drop(true);
        // A wedged firmware mailbox must not stall the supervisor loop.
        match tokio::time::timeout(Duration::from_secs(5), cmd.output()).await {
            Ok(Ok(o)) if o.status.success() => info!(
                "vcgencmd display_power {val}: {}",
                String::from_utf8_lossy(&o.stdout).trim()
            ),
            Ok(Ok(o)) => warn!(
                "vcgencmd display_power {val} failed: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            ),
            Ok(Err(_)) => warn!("vcgencmd not available (cannot set display power)"),
            Err(_) => warn!("vcgencmd display_power {val} timed out"),
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = on;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn acts_only_on_transitions() {
        let mut d = Display::new(PowerMethod::Disabled);
        assert!(d.set(true).await, "first call always applies");
        assert!(!d.set(true).await);
        assert!(d.set(false).await);
        assert!(!d.set(false).await);
        d.restore().await;
        assert_eq!(d.on, Some(true), "restore turns the panel back on");
    }

    #[tokio::test]
    async fn restore_leaves_untouched_panel_alone() {
        let mut d = Display::new(PowerMethod::Disabled);
        d.restore().await;
        assert_eq!(d.on, None);
    }

    // Never issues the real ioctl: on a developer's Linux text console it
    // would blank their screen.
    #[test]
    fn console_failure_is_reported_once_then_skipped() {
        let mut d = Display::new(PowerMethod::Console);
        assert!(d.note_console(Ok(())));
        assert!(d.console_ok);
        let err = std::io::Error::from_raw_os_error(25); // ENOTTY
        assert!(!d.note_console(Err(err)));
        assert!(!d.console_ok);
        // From now on the ioctl is skipped entirely.
        assert!(!d.console_quiet(false));
        d.on = Some(false);
        d.hold_off();
    }
}
