use crate::config::ScheduleConfig;
use anyhow::{anyhow, Context, Result};
use chrono::{Local, NaiveTime, Timelike};
use std::cmp::Ordering;
use std::time::Duration;

/// Daily on-window. `on > off` wraps past midnight; `on == off` means always on.
#[derive(Debug, Clone, Copy)]
pub struct Window {
    pub on:  NaiveTime,
    pub off: NaiveTime,
}

impl Window {
    pub fn parse(cfg: &ScheduleConfig) -> Result<Self> {
        Ok(Self {
            on:  parse_hhmm(&cfg.on_time).context("schedule.on_time")?,
            off: parse_hhmm(&cfg.off_time).context("schedule.off_time")?,
        })
    }

    pub fn is_on_now(&self) -> bool {
        self.contains(Local::now().time())
    }

    pub fn contains(&self, t: NaiveTime) -> bool {
        match self.on.cmp(&self.off) {
            Ordering::Equal   => true,
            Ordering::Less    => self.on <= t && t < self.off,
            Ordering::Greater => t >= self.on || t < self.off,
        }
    }
}

fn parse_hhmm(s: &str) -> Result<NaiveTime> {
    let bad = || anyhow!("expected HH:MM (24-hour), got `{s}`");
    let (h, m) = s.trim().split_once(':').ok_or_else(bad)?;
    let h: u32 = h.trim().parse().map_err(|_| bad())?;
    let m: u32 = m.trim().parse().map_err(|_| bad())?;
    NaiveTime::from_hms_opt(h, m, 0).ok_or_else(bad)
}

/// Time until just after the next wall-clock minute boundary, so schedule
/// edges are acted on within milliseconds rather than up to a second late.
pub fn until_next_minute() -> Duration {
    let now = Local::now();
    // nanosecond() exceeds 1e9 during a leap second; clamp it.
    let into_minute = Duration::new(u64::from(now.second()), now.nanosecond().min(999_999_999));
    Duration::from_secs(60).saturating_sub(into_minute) + Duration::from_millis(50)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> NaiveTime {
        parse_hhmm(s).unwrap()
    }

    fn window(on: &str, off: &str) -> Window {
        Window::parse(&ScheduleConfig { enabled: true, on_time: on.into(), off_time: off.into() }).unwrap()
    }

    #[test]
    fn daytime_window() {
        let w = window("07:00", "23:00");
        assert!(!w.contains(t("06:59")));
        assert!(w.contains(t("07:00")));
        assert!(w.contains(t("22:59")));
        assert!(!w.contains(t("23:00")));
    }

    #[test]
    fn overnight_window_wraps_midnight() {
        let w = window("22:00", "06:00");
        assert!(w.contains(t("22:00")));
        assert!(w.contains(t("00:00")));
        assert!(w.contains(t("05:59")));
        assert!(!w.contains(t("06:00")));
        assert!(!w.contains(t("12:00")));
    }

    #[test]
    fn equal_times_mean_always_on() {
        let w = window("08:00", "08:00");
        assert!(w.contains(t("00:00")));
        assert!(w.contains(t("08:00")));
        assert!(w.contains(t("23:59")));
    }

    #[test]
    fn parse_accepts_loose_input_and_rejects_garbage() {
        assert_eq!(t(" 7:05 "), NaiveTime::from_hms_opt(7, 5, 0).unwrap());
        for bad in ["24:00", "12:60", "7", "ab:cd", ""] {
            assert!(parse_hhmm(bad).is_err(), "accepted `{bad}`");
        }
        let err = Window::parse(&ScheduleConfig { enabled: true, on_time: "7".into(), off_time: "23:00".into() })
            .unwrap_err();
        assert!(format!("{err:#}").contains("schedule.on_time"));
    }

    #[test]
    fn next_minute_is_within_a_minute() {
        let d = until_next_minute();
        assert!(d > Duration::ZERO && d <= Duration::from_millis(60_050));
    }
}
