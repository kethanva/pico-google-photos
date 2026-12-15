mod chromium;
mod compositor;
mod config;
mod display_power;
mod schedule;

use anyhow::{Context, Result};
use clap::Parser;
use config::Config;
use log::{error, info, warn};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::sleep;

/// First restart delay after a failure; doubles on each quick failure in a row.
const BACKOFF_MIN: Duration = Duration::from_secs(3);
/// Cap, so a broken setup (no seatd, no DRM device…) retries once a minute
/// instead of relaunching Chromium every few seconds.
const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// A session that stays up this long counts as healthy and resets the backoff.
const HEALTHY_UPTIME: Duration = Duration::from_secs(120);
/// After switching the display off, look again this soon: the console blank
/// can be undone by seatd handing the VT back to text mode after Cage exits.
const DISPLAY_SETTLE: Duration = Duration::from_secs(2);

#[derive(Parser, Debug)]
#[command(name = "pico-google-photos", version, about)]
struct Cli {
    #[arg(short, long, env = "PICO_GP_CONFIG", default_value_t = default_config_path())]
    config: String,

    #[arg(long)]
    print_args: bool,
}

fn default_config_path() -> String {
    dirs::config_dir()
        .map(|p| p.join("pico-google-photos").join("config.toml"))
        .unwrap_or_else(|| PathBuf::from("/etc/pico-google-photos/config.toml"))
        .display()
        .to_string()
}

// A supervisor that mostly sleeps needs no worker pool: a single-threaded
// runtime saves the per-core threads and their stacks on a 512 MB Pi.
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    init_logging();

    let cli = Cli::parse();
    let cfg = Config::load(Path::new(&cli.config))
        .with_context(|| format!("loading config {}", cli.config))?;

    if cli.print_args {
        for a in chromium::build_args(&cfg.browser) {
            println!("{a}");
        }
        return Ok(());
    }

    info!(
        "pico-google-photos {} starting; url={}",
        env!("CARGO_PKG_VERSION"),
        cfg.browser.url
    );

    let window = if cfg.schedule.enabled {
        Some(schedule::Window::parse(&cfg.schedule)?)
    } else {
        None
    };
    let reload_every = match cfg.browser.reload_every_secs {
        0 => None,
        secs => Some(Duration::from_secs(secs)),
    };
    let launcher = compositor::Launcher::new(&cfg.display, &cfg.browser);
    compositor::clear_stale_profile_lock(&cfg.browser.profile_dir);

    let mut signals = Signals::new()?;
    let mut display = display_power::Display::new(cfg.display.power_method);
    let mut backoff = Backoff::default();

    let reason = 'supervise: loop {
        if let Some(w) = window {
            if !w.is_on_now() {
                let nap = if display.set(false).await {
                    info!("outside on-window; display off until {}", w.on.format("%H:%M"));
                    DISPLAY_SETTLE
                } else {
                    display.hold_off();
                    schedule::until_next_minute()
                };
                match sleep_or_signal(nap, &mut signals).await {
                    Some(sig) => break 'supervise sig,
                    None => continue 'supervise,
                }
            }
            display.set(true).await;
        }

        // A stop request that arrived while we were busy (a reload shutdown
        // takes up to ~13 s, vcgencmd up to 5 s) is buffered: honour it now
        // rather than launching a Chromium only to kill it straight away.
        if let Some(sig) = pending_signal(&mut signals).await {
            break 'supervise sig;
        }

        let mut session = match launcher.spawn() {
            Ok(s) => s,
            Err(e) => {
                let delay = backoff.next();
                error!("spawn failed: {e:#}; retrying in {}s", delay.as_secs());
                if let Some(sig) = sleep_or_signal(delay, &mut signals).await {
                    break 'supervise sig;
                }
                continue 'supervise;
            }
        };

        tokio::select! {
            status = session.wait() => {
                let uptime = session.uptime();
                if uptime >= HEALTHY_UPTIME {
                    backoff.reset();
                }
                let delay = backoff.next();
                match status {
                    Ok(s)  => warn!("session exited ({s}) after {}s; restarting in {}s", uptime.as_secs(), delay.as_secs()),
                    Err(e) => error!("{e:#}; restarting in {}s", delay.as_secs()),
                }
                if let Some(sig) = sleep_or_signal(delay, &mut signals).await {
                    break 'supervise sig;
                }
            }
            () = window_closes(window) => {
                info!("schedule window ended; stopping session");
                session.shutdown().await;
            }
            () = reload_due(reload_every) => {
                info!("reload_every_secs elapsed; restarting session");
                session.shutdown().await;
                backoff.reset();
            }
            sig = signals.recv() => {
                info!("{sig}: stopping session");
                session.shutdown().await;
                break 'supervise sig;
            }
        }
    };

    info!("{reason}: exiting");
    display.restore().await;
    Ok(())
}

fn init_logging() {
    let mut builder =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    // Under systemd, journald timestamps every line already.
    if std::env::var_os("JOURNAL_STREAM").is_some() {
        builder.format_timestamp(None);
    }
    builder.init();
}

/// Sleeps for `d` unless a termination signal arrives first, in which case
/// that signal's name is returned. Keeps every wait in the loop interruptible,
/// so `systemctl stop` never has to sit out a backoff or relaunch Chromium.
async fn sleep_or_signal(d: Duration, signals: &mut Signals) -> Option<&'static str> {
    tokio::select! {
        () = sleep(d) => None,
        sig = signals.recv() => Some(sig),
    }
}

/// A termination signal that has already arrived, without waiting for one.
async fn pending_signal(signals: &mut Signals) -> Option<&'static str> {
    tokio::select! {
        biased;
        sig = signals.recv() => Some(sig),
        () = std::future::ready(()) => None,
    }
}

/// Resolves at the first minute boundary outside the on-window; never
/// resolves without a schedule.
async fn window_closes(window: Option<schedule::Window>) {
    let Some(w) = window else {
        return std::future::pending().await;
    };
    loop {
        sleep(schedule::until_next_minute()).await;
        if !w.is_on_now() {
            return;
        }
    }
}

async fn reload_due(every: Option<Duration>) {
    match every {
        Some(d) => sleep(d).await,
        None => std::future::pending().await,
    }
}

/// SIGTERM / SIGINT / SIGHUP on Unix; Ctrl-C elsewhere (lets the crate build
/// and its tests run on any development host). SIGHUP is caught too because
/// its default action would kill the supervisor on the spot (say, a dropped
/// SSH session running it by hand), leaving Cage and Chromium running and the
/// panel blanked.
struct Signals {
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
    #[cfg(unix)]
    int:  tokio::signal::unix::Signal,
    #[cfg(unix)]
    hup:  tokio::signal::unix::Signal,
}

impl Signals {
    fn new() -> Result<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            Ok(Self {
                term: signal(SignalKind::terminate()).context("install SIGTERM handler")?,
                int:  signal(SignalKind::interrupt()).context("install SIGINT handler")?,
                hup:  signal(SignalKind::hangup()).context("install SIGHUP handler")?,
            })
        }
        #[cfg(not(unix))]
        Ok(Self {})
    }

    async fn recv(&mut self) -> &'static str {
        #[cfg(unix)]
        {
            tokio::select! {
                _ = self.term.recv() => "SIGTERM",
                _ = self.int.recv()  => "SIGINT",
                _ = self.hup.recv()  => "SIGHUP",
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
            "Ctrl-C"
        }
    }
}

/// Exponential restart delay: BACKOFF_MIN, doubling up to BACKOFF_MAX.
struct Backoff {
    next: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self { next: BACKOFF_MIN }
    }
}

impl Backoff {
    fn next(&mut self) -> Duration {
        let d = self.next;
        self.next = (d * 2).min(BACKOFF_MAX);
        d
    }

    fn reset(&mut self) {
        self.next = BACKOFF_MIN;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_caps_and_resets() {
        let mut b = Backoff::default();
        let secs: Vec<u64> = (0..7).map(|_| b.next().as_secs()).collect();
        assert_eq!(secs, [3, 6, 12, 24, 48, 60, 60]);
        b.reset();
        assert_eq!(b.next(), BACKOFF_MIN);
    }

    #[test]
    fn cli_parses() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
        let cli = Cli::parse_from(["pico-google-photos", "--config", "/tmp/x.toml", "--print-args"]);
        assert_eq!(cli.config, "/tmp/x.toml");
        assert!(cli.print_args);
    }
}
