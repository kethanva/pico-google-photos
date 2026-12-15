use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};

const DEFAULT_URL: &str = "https://photos.google.com/";

const DEFAULT_MOBILE_UA: &str = "Mozilla/5.0 (Linux; Android 13; Pixel 5) AppleWebKit/537.36 Chrome/120 Mobile Safari/537.36";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub browser:  BrowserConfig,
    pub display:  DisplayConfig,
    pub schedule: ScheduleConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct BrowserConfig {
    pub url:               String,
    pub user_agent:        String,
    pub profile_dir:       PathBuf,
    pub chromium_binary:   String,
    pub extra_flags:       Vec<String>,
    pub reload_every_secs: u64,
    pub low_ram:           bool,
    pub app_mode:          bool,
    pub disable_gpu:       bool,
    pub ephemeral_cache:   bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DisplayConfig {
    pub compositor:   String,
    pub cage_flags:   Vec<String>,
    pub power_method: PowerMethod,
}

/// How the schedule turns the panel off and on. Which mechanism works depends
/// on the video driver, so `auto` uses both: each is a no-op where it does not
/// apply.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PowerMethod {
    /// Console blanking plus `vcgencmd`.
    #[default]
    Auto,
    /// Blank the Linux console. Under full KMS (`vc4-kms-v3d`, the Bookworm
    /// default) this makes DRM switch the HDMI output off.
    Console,
    /// `vcgencmd display_power`: firmware display stack (fkms / legacy) only.
    Vcgencmd,
    /// Leave the panel alone; the session is still stopped off-hours.
    #[serde(rename = "none")]
    Disabled,
}

impl PowerMethod {
    pub fn uses_console(self) -> bool {
        matches!(self, Self::Auto | Self::Console)
    }

    pub fn uses_vcgencmd(self) -> bool {
        matches!(self, Self::Auto | Self::Vcgencmd)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ScheduleConfig {
    pub enabled:  bool,
    pub on_time:  String,
    pub off_time: String,
}

impl Default for BrowserConfig {
    fn default() -> Self {
        let profile_dir = dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("/var/lib/pico-google-photos"))
            .join("pico-google-photos")
            .join("profile");

        Self {
            url:               DEFAULT_URL.to_string(),
            user_agent:        DEFAULT_MOBILE_UA.to_string(),
            profile_dir,
            chromium_binary:   "chromium".to_string(),
            extra_flags:       Vec::new(),
            reload_every_secs: 0,
            low_ram:           true,
            app_mode:          true,
            disable_gpu:       true,
            ephemeral_cache:   true,
        }
    }
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            compositor:   "cage".to_string(),
            cage_flags:   vec!["-s".to_string()],
            power_method: PowerMethod::Auto,
        }
    }
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        Self {
            enabled:  false,
            on_time:  "07:00".to_string(),
            off_time: "23:00".to_string(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                log::info!("no config at {}; using built-in defaults", path.display());
                return Ok(Self::default());
            }
            Err(e) => return Err(e).with_context(|| format!("read config {}", path.display())),
        };
        let (mut cfg, unknown) =
            Self::parse(&text).with_context(|| format!("parse config {}", path.display()))?;
        // A misspelt key, or one under the wrong [section], would otherwise be
        // dropped without a trace and its default used instead.
        for key in unknown {
            log::warn!(
                "{}: unknown setting `{key}` ignored (misspelt, or under the wrong [section]?)",
                path.display()
            );
        }
        cfg.browser.profile_dir = expand_home(&cfg.browser.profile_dir);
        if !cfg.browser.profile_dir.is_absolute() {
            log::warn!(
                "browser.profile_dir `{}` is relative, so it resolves against the service's \
                 working directory; use an absolute path or ~/…",
                cfg.browser.profile_dir.display()
            );
        }
        Ok(cfg)
    }

    /// Parses config text, also returning the dotted paths of keys it ignored.
    fn parse(text: &str) -> Result<(Self, Vec<String>), toml::de::Error> {
        let mut unknown = Vec::new();
        let cfg = serde_ignored::deserialize(toml::Deserializer::new(text), |key| {
            unknown.push(key.to_string());
        })?;
        Ok((cfg, unknown))
    }
}

/// `~` or `~/…` → the user's home directory. Any other path is returned as is.
fn expand_home(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), dirs::home_dir()) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Defaults must remain tuned for Pi Zero 2 W (the lowest supported target).
    // Bumping these requires an explicit decision — change the test in the same diff.
    #[test]
    fn defaults_target_pi_zero_2_w() {
        let b = BrowserConfig::default();
        assert!(b.app_mode,        "app_mode must default true (chromeless --app=URL)");
        assert!(b.disable_gpu,     "disable_gpu must default true (software render — safest on Pi Zero)");
        assert!(b.ephemeral_cache, "ephemeral_cache must default true (no SD-card writes)");
        assert!(b.low_ram,         "low_ram must default true (process limits + small JS heap)");
        assert_eq!(b.url, "https://photos.google.com/");
        assert!(b.user_agent.contains("Pixel 5"),    "UA must spoof a mobile device");
        assert!(b.user_agent.contains("Mobile Safari"));
        assert_eq!(b.chromium_binary, "chromium");
        assert_eq!(b.reload_every_secs, 0);
        assert!(b.extra_flags.is_empty());
    }

    #[test]
    fn schedule_default_disabled() {
        let s = ScheduleConfig::default();
        assert!(!s.enabled);
        assert_eq!(s.on_time,  "07:00");
        assert_eq!(s.off_time, "23:00");
    }

    // The installer seeds users' configs from config.example.toml, so it must
    // parse and must not pin a user-specific profile_dir (e.g. /home/pi, which
    // does not exist for any other account).
    #[test]
    fn example_config_parses_with_defaults() {
        let cfg: Config = toml::from_str(include_str!("../config.example.toml")).unwrap();
        let def = BrowserConfig::default();
        assert_eq!(cfg.browser.profile_dir, def.profile_dir);
        assert_eq!(cfg.browser.url, def.url);
        assert_eq!(cfg.browser.user_agent, def.user_agent);
        assert!(cfg.browser.app_mode && cfg.browser.disable_gpu);
        assert!(cfg.browser.ephemeral_cache && cfg.browser.low_ram);
        assert!(!cfg.schedule.enabled);
        assert_eq!(cfg.display.power_method, PowerMethod::Auto);
    }

    #[test]
    fn partial_config_fills_defaults() {
        let cfg: Config = toml::from_str("[browser]\nreload_every_secs = 3600\n").unwrap();
        assert_eq!(cfg.browser.reload_every_secs, 3600);
        assert!(cfg.browser.low_ram);
        assert_eq!(cfg.display.compositor, "cage");
    }

    #[test]
    fn unknown_keys_are_reported_not_fatal() {
        let text = "[browser]\nlow_rma = false\n[display]\npower_methods = \"console\"\n\
                    [schedule]\npower_method = \"none\"\nenabled = true\n[extra]\nx = 1\n";
        let (cfg, mut unknown) = Config::parse(text).unwrap();
        unknown.sort();
        assert_eq!(unknown, ["browser.low_rma", "display.power_methods", "extra", "schedule.power_method"]);
        // Known keys next to them still apply; the misspelt ones keep their defaults.
        assert!(cfg.schedule.enabled);
        assert!(cfg.browser.low_ram);
        assert_eq!(cfg.display.power_method, PowerMethod::Auto);
    }

    #[test]
    fn example_config_has_no_unknown_keys() {
        let (_, unknown) = Config::parse(include_str!("../config.example.toml")).unwrap();
        assert!(unknown.is_empty(), "{unknown:?}");
    }

    #[test]
    fn invalid_values_are_errors_with_location() {
        let err = Config::parse("[browser]\nlow_ram = \"yes\"\n").unwrap_err().to_string();
        assert!(err.contains("line 2"), "{err}");
        let err = Config::parse("[display]\npower_method = \"off\"\n").unwrap_err().to_string();
        assert!(err.contains("unknown variant") && err.contains("console"), "{err}");
    }

    #[test]
    fn tilde_expands_to_home() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(expand_home(Path::new("~/kiosk/profile")), home.join("kiosk").join("profile"));
        assert_eq!(expand_home(Path::new("~")), home);
        assert_eq!(expand_home(Path::new("/srv/profile")), PathBuf::from("/srv/profile"));
        // `~user` is not ours to resolve.
        assert_eq!(expand_home(Path::new("~pi/profile")), PathBuf::from("~pi/profile"));
    }

    #[test]
    fn display_default_is_cage() {
        let d = DisplayConfig::default();
        assert_eq!(d.compositor, "cage");
        assert_eq!(d.cage_flags, vec!["-s"]);
        assert_eq!(d.power_method, PowerMethod::Auto);
    }

    #[test]
    fn power_method_parses_and_maps_to_mechanisms() {
        let parse = |v: &str| {
            toml::from_str::<Config>(&format!("[display]\npower_method = \"{v}\"\n"))
                .map(|c| c.display.power_method)
        };
        let cases = [
            ("auto",     PowerMethod::Auto,     true,  true),
            ("console",  PowerMethod::Console,  true,  false),
            ("vcgencmd", PowerMethod::Vcgencmd, false, true),
            ("none",     PowerMethod::Disabled, false, false),
        ];
        for (text, method, console, vcgencmd) in cases {
            assert_eq!(parse(text).unwrap(), method);
            assert_eq!(method.uses_console(), console, "{text}");
            assert_eq!(method.uses_vcgencmd(), vcgencmd, "{text}");
        }
        assert!(parse("disabled").is_err());
        assert!(parse("Auto").is_err());
    }
}
