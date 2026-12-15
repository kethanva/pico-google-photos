use crate::chromium;
use crate::config::{BrowserConfig, DisplayConfig};
use anyhow::{Context, Result};
use log::{info, warn};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};
use tokio::process::{Child, Command};

const CHROMIUM_CANDIDATES: &[&str] = &["chromium", "chromium-browser"];

/// Time Chromium gets after SIGTERM to flush cookies and session state.
#[cfg(target_os = "linux")]
const BROWSER_GRACE: Duration = Duration::from_secs(10);
/// Time the compositor gets after SIGTERM before it is SIGKILLed.
#[cfg(unix)]
const COMPOSITOR_GRACE: Duration = Duration::from_secs(3);

/// The full compositor + Chromium command line, resolved once at startup and
/// reused for every restart.
pub struct Launcher {
    compositor:  String,
    args:        Vec<String>,
    profile_dir: PathBuf,
}

impl Launcher {
    pub fn new(display: &DisplayConfig, browser: &BrowserConfig) -> Self {
        let chromium_bin  = resolve_chromium(&browser.chromium_binary);
        let chromium_args = chromium::build_args(browser);

        let mut args = Vec::with_capacity(display.cage_flags.len() + 2 + chromium_args.len());
        args.extend(display.cage_flags.iter().cloned());
        args.push("--".to_string());
        args.push(chromium_bin);
        args.extend(chromium_args);

        info!("launch command: {} {}", display.compositor, args.join(" "));

        Self {
            compositor:  display.compositor.clone(),
            args,
            profile_dir: browser.profile_dir.clone(),
        }
    }

    pub fn spawn(&self) -> Result<Session> {
        create_private_dir(&self.profile_dir)
            .with_context(|| format!("create profile dir {}", self.profile_dir.display()))?;

        let child = Command::new(&self.compositor)
            .args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| {
                format!(
                    "spawn compositor `{}` (is it installed? \
                     `sudo apt-get install -y cage chromium` on Bookworm, \
                     or `cage chromium-browser` on Bullseye)",
                    self.compositor
                )
            })?;

        Ok(Session { child, started: Instant::now() })
    }
}

// Bookworm renamed `chromium-browser` to `chromium`. If the configured binary
// is not on PATH (and not an absolute path), try the alternate name before
// failing — keeps a single config working across Bullseye and Bookworm.
fn resolve_chromium(configured: &str) -> String {
    if configured.contains('/') && is_executable(Path::new(configured)) {
        return configured.to_string();
    }
    if which(configured).is_some() {
        return configured.to_string();
    }
    for cand in CHROMIUM_CANDIDATES.iter().filter(|c| **c != configured) {
        if let Some(p) = which(cand) {
            warn!(
                "configured chromium_binary `{configured}` not found; \
                 falling back to `{cand}` at {}",
                p.display()
            );
            return cand.to_string();
        }
    }
    warn!("chromium_binary `{configured}` not found (nor any of {CHROMIUM_CANDIDATES:?}); is Chromium installed?");
    configured.to_string()
}

/// Creates `path` and any missing parents as 0700, as Chromium itself would:
/// the profile holds the Google login. Existing directories are left alone.
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// Removes the profile lock that a power cut or a hostname change left behind.
/// Chromium reads a lock naming another host as "profile in use on another
/// computer" and shows a dialog nobody can dismiss on a kiosk. Call once,
/// before the first launch, when no Chromium of ours can be running.
pub fn clear_stale_profile_lock(profile_dir: &Path) {
    let Ok(target) = std::fs::read_link(profile_dir.join("SingletonLock")) else {
        return;
    };
    let target = target.to_string_lossy();
    // Someone else's Chromium (a manual debug run) may be using this profile.
    if lock_owner_pid(&target).is_some_and(is_running_chromium) {
        warn!(
            "profile {} is locked by a running Chromium ({target}); leaving the lock",
            profile_dir.display()
        );
        return;
    }
    for name in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
        match std::fs::remove_file(profile_dir.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => warn!("remove stale {name}: {e}"),
        }
    }
    info!("removed stale Chromium profile lock ({target})");
}

/// The pid in a SingletonLock target, `<hostname>-<pid>`. Hostnames may
/// contain '-' themselves, so split at the last one.
fn lock_owner_pid(target: &str) -> Option<u32> {
    target.rsplit_once('-')?.1.parse().ok()
}

fn is_running_chromium(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        // `chromium`, or `chromium-browse` (comm is cut at 15 bytes).
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .is_ok_and(|comm| comm.starts_with("chrom"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        false
    }
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|full| is_executable(full))
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// One running compositor (Cage) with Chromium as its only client.
pub struct Session {
    child:   Child,
    started: Instant,
}

impl Session {
    pub fn uptime(&self) -> Duration {
        self.started.elapsed()
    }

    /// Resolves when the compositor exits on its own (crash, or Chromium quit).
    pub async fn wait(&mut self) -> Result<ExitStatus> {
        self.child.wait().await.context("waiting on compositor")
    }

    /// Stops the session, escalating only as far as needed:
    /// 1. SIGTERM Chromium so it shuts down cleanly and flushes the profile
    ///    (a SIGKILL can lose recent cookie writes, i.e. the Google login);
    ///    Cage exits by itself once its client is gone.
    /// 2. SIGTERM Cage, which disconnects its clients and reaps Chromium.
    /// 3. SIGKILL Cage plus every descendant, so no orphaned Chromium keeps
    ///    the profile locked and blocks the next launch.
    pub async fn shutdown(&mut self) {
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
        #[cfg(unix)]
        {
            if let Some(pid) = self.child.id() {
                if self.terminate(pid).await {
                    return;
                }
            }
        }
        self.force_kill().await;
    }

    /// Steps 1–2 of `shutdown`. Returns true once the compositor has exited.
    #[cfg(unix)]
    async fn terminate(&mut self, pid: u32) -> bool {
        use nix::sys::signal::Signal;

        #[cfg(target_os = "linux")]
        {
            let browsers = procfs::children(pid);
            if !browsers.is_empty() {
                send_signal(&browsers, Signal::SIGTERM);
                if self.exits_within(BROWSER_GRACE).await {
                    return true;
                }
                warn!("chromium still running {}s after SIGTERM", BROWSER_GRACE.as_secs());
            }
        }

        send_signal(&[pid], Signal::SIGTERM);
        if self.exits_within(COMPOSITOR_GRACE).await {
            return true;
        }
        warn!(
            "compositor still running {}s after SIGTERM; force-stopping",
            COMPOSITOR_GRACE.as_secs()
        );
        false
    }

    #[cfg(unix)]
    async fn exits_within(&mut self, limit: Duration) -> bool {
        matches!(tokio::time::timeout(limit, self.child.wait()).await, Ok(Ok(_)))
    }

    async fn force_kill(&mut self) {
        // Snapshot the tree first: once Cage dies its children are re-parented
        // and can no longer be found from its pid.
        #[cfg(target_os = "linux")]
        let tree = self.child.id().map(procfs::descendants).unwrap_or_default();

        if let Err(e) = self.child.kill().await {
            warn!("kill compositor: {e}");
        }

        #[cfg(target_os = "linux")]
        send_signal(&tree, nix::sys::signal::Signal::SIGKILL);
    }
}

#[cfg(unix)]
fn send_signal(pids: &[u32], sig: nix::sys::signal::Signal) {
    use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
    for &pid in pids {
        // Never 0 or negative: kill(2) would treat those as process groups,
        // which would include the supervisor itself.
        let Ok(raw) = i32::try_from(pid) else { continue };
        if raw <= 0 {
            continue;
        }
        match kill(Pid::from_raw(raw), sig) {
            Ok(()) | Err(Errno::ESRCH) => {}
            Err(e) => warn!("{sig} to pid {pid}: {e}"),
        }
    }
}

/// Minimal reader for the process tree in /proc.
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod procfs {
    /// (pid, ppid) for every process visible in /proc right now.
    fn table() -> Vec<(u32, u32)> {
        let Ok(dir) = std::fs::read_dir("/proc") else { return Vec::new() };
        dir.filter_map(|entry| {
            let entry = entry.ok()?;
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            Some((pid, parse_ppid(&stat)?))
        })
        .collect()
    }

    /// Field 4 of /proc/<pid>/stat. Field 2 (comm) is parenthesised and may
    /// itself contain spaces or ')', so parse from the last ')'.
    pub fn parse_ppid(stat: &str) -> Option<u32> {
        let rest = &stat[stat.rfind(')')? + 1..];
        rest.split_whitespace().nth(1)?.parse().ok()
    }

    pub fn children(pid: u32) -> Vec<u32> {
        children_in(&table(), pid)
    }

    pub fn descendants(root: u32) -> Vec<u32> {
        descendants_in(&table(), root)
    }

    pub fn children_in(table: &[(u32, u32)], pid: u32) -> Vec<u32> {
        table.iter().filter(|&&(_, ppid)| ppid == pid).map(|&(p, _)| p).collect()
    }

    /// Every process below `root`, parents before children.
    pub fn descendants_in(table: &[(u32, u32)], root: u32) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::new();
        let mut i = 0;
        let mut parent = root;
        loop {
            for child in children_in(table, parent) {
                // /proc is not an atomic snapshot; guard against pid reuse
                // producing a cycle.
                if child != root && !out.contains(&child) {
                    out.push(child);
                }
            }
            let Some(&next) = out.get(i) else { return out };
            parent = next;
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::procfs::*;
    use super::lock_owner_pid;

    #[test]
    fn lock_owner_pid_parses_hostnames_with_dashes() {
        assert_eq!(lock_owner_pid("photo-frame-1234"), Some(1234));
        assert_eq!(lock_owner_pid("raspberrypi-7"), Some(7));
        assert_eq!(lock_owner_pid("nodash"), None);
        assert_eq!(lock_owner_pid("host-"), None);
    }

    #[cfg(unix)]
    #[test]
    fn stale_lock_is_removed() {
        use super::clear_stale_profile_lock;
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("pgp-lock-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // pid above the kernel's pid_max, so certainly not running.
        symlink("oldhost-99999999", dir.join("SingletonLock")).unwrap();
        symlink("/nonexistent/SingletonSocket", dir.join("SingletonSocket")).unwrap();
        clear_stale_profile_lock(&dir);
        assert!(std::fs::symlink_metadata(dir.join("SingletonLock")).is_err());
        assert!(std::fs::symlink_metadata(dir.join("SingletonSocket")).is_err());
        // No lock at all is fine too.
        clear_stale_profile_lock(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ppid_parses_after_last_paren() {
        assert_eq!(parse_ppid("1234 (chromium) S 99 1234 1234 0 -1"), Some(99));
        // comm may contain spaces and parentheses.
        assert_eq!(parse_ppid("77 (Web Content (x)) R 42 77 77"), Some(42));
        assert_eq!(parse_ppid("garbage"), None);
        assert_eq!(parse_ppid("5 (x) S"), None);
    }

    #[test]
    fn walks_process_tree() {
        // cage(10) -> chromium(11) -> {zygote(12) -> renderer(14), gpu(13)}; 20 unrelated.
        let table = [(10, 1), (11, 10), (12, 11), (13, 11), (14, 12), (20, 1)];
        assert_eq!(children_in(&table, 10), vec![11]);
        let mut d = descendants_in(&table, 10);
        d.sort_unstable();
        assert_eq!(d, vec![11, 12, 13, 14]);
        assert!(descendants_in(&table, 14).is_empty());
    }

    #[test]
    fn tree_walk_survives_cycles() {
        let table = [(2, 3), (3, 2), (4, 3)];
        let mut d = descendants_in(&table, 2);
        d.sort_unstable();
        assert_eq!(d, vec![3, 4]);
    }
}
