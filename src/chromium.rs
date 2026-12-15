use crate::config::BrowserConfig;

const ENABLE_FEATURES:  &str = "--enable-features=";
const DISABLE_FEATURES: &str = "--disable-features=";
const JS_FLAGS:         &str = "--js-flags=";

pub fn build_args(cfg: &BrowserConfig) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "--kiosk".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--noerrdialogs".into(),
        "--disable-infobars".into(),
        "--disable-session-crashed-bubble".into(),
        "--overscroll-history-navigation=0".into(),
        "--password-store=basic".into(),
        "--autoplay-policy=no-user-gesture-required".into(),
        "--ozone-platform=wayland".into(),
        format!("--user-data-dir={}", cfg.profile_dir.display()),
        format!("--user-agent={}", cfg.user_agent),
    ];

    // Chromium keeps only the last occurrence of a switch, so a user's
    // `--enable-features=…` in extra_flags would silently drop ours. These
    // list-valued switches are collected here and emitted once, merged.
    let mut enable:   Vec<String> = vec!["UseOzonePlatform".into()];
    let mut disable:  Vec<String> = ["Translate", "TranslateUI", "InfiniteSessionRestore"]
        .map(String::from)
        .into();
    let mut js_flags: Vec<String> = Vec::new();

    if cfg.disable_gpu {
        args.extend([
            "--disable-gpu".into(),
            "--disable-software-rasterizer".into(),
        ]);
    } else {
        args.extend([
            "--enable-gpu-rasterization".into(),
            "--ignore-gpu-blocklist".into(),
            "--disable-gpu-driver-bug-workarounds".into(),
        ]);
    }

    if cfg.low_ram {
        args.extend([
            "--disable-dev-shm-usage".into(),
            "--process-per-site".into(),
            "--renderer-process-limit=2".into(),
            "--memory-pressure-off".into(),
        ]);
        js_flags.push("--max-old-space-size=128".into());
    }

    if cfg.ephemeral_cache {
        args.push("--disk-cache-dir=/dev/null".into());
        args.push("--disk-cache-size=1".into());
        args.push("--media-cache-size=1".into());
    } else if cfg.low_ram {
        args.push("--disk-cache-size=33554432".into());
        args.push("--media-cache-size=16777216".into());
    }

    for flag in &cfg.extra_flags {
        if let Some(list) = flag.strip_prefix(ENABLE_FEATURES) {
            merge_features(list, &mut enable, &mut disable);
        } else if let Some(list) = flag.strip_prefix(DISABLE_FEATURES) {
            merge_features(list, &mut disable, &mut enable);
        } else if let Some(v) = flag.strip_prefix(JS_FLAGS) {
            // V8 applies flags in order, so the user's values still win.
            js_flags.push(v.to_string());
        } else {
            args.push(flag.clone());
        }
    }

    for (switch, values, sep) in [
        (ENABLE_FEATURES, &enable, ","),
        (DISABLE_FEATURES, &disable, ","),
        (JS_FLAGS, &js_flags, " "),
    ] {
        if !values.is_empty() {
            args.push(format!("{switch}{}", values.join(sep)));
        }
    }

    if cfg.app_mode {
        args.push(format!("--app={}", cfg.url));
    } else {
        args.push(cfg.url.clone());
    }
    args
}

/// Adds each comma-separated feature in `list` to `into` and removes it from
/// `from`, so the user's explicit choice beats our default.
fn merge_features(list: &str, into: &mut Vec<String>, from: &mut Vec<String>) {
    for feature in list.split(',').map(str::trim).filter(|f| !f.is_empty()) {
        from.retain(|f| f != feature);
        if !into.iter().any(|f| f == feature) {
            into.push(feature.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_switch<'a>(args: &'a [String], prefix: &str) -> Vec<&'a str> {
        args.iter().filter_map(|a| a.strip_prefix(prefix)).collect()
    }

    #[test]
    fn default_args_target_pi_zero() {
        let cfg = BrowserConfig::default();
        let args = build_args(&cfg);
        for flag in ["--kiosk", "--disable-gpu", "--disk-cache-dir=/dev/null", "--process-per-site"] {
            assert!(args.iter().any(|a| a == flag), "missing {flag}");
        }
        assert_eq!(args.last().unwrap(), "--app=https://photos.google.com/");
        assert_eq!(with_switch(&args, ENABLE_FEATURES), ["UseOzonePlatform"]);
        assert_eq!(with_switch(&args, DISABLE_FEATURES), ["Translate,TranslateUI,InfiniteSessionRestore"]);
        assert_eq!(with_switch(&args, JS_FLAGS), ["--max-old-space-size=128"]);
    }

    #[test]
    fn extra_flags_merge_into_list_switches() {
        let cfg = BrowserConfig {
            extra_flags: vec![
                "--enable-features=VaapiVideoDecoder,Translate".into(),
                "--disable-features=Foo".into(),
                "--js-flags=--expose-gc".into(),
                "--force-device-scale-factor=1.5".into(),
            ],
            ..BrowserConfig::default()
        };
        let args = build_args(&cfg);

        // Exactly one of each list switch, containing defaults plus the user's.
        assert_eq!(with_switch(&args, ENABLE_FEATURES), ["UseOzonePlatform,VaapiVideoDecoder,Translate"]);
        // The user enabled Translate, so it no longer appears as disabled.
        assert_eq!(with_switch(&args, DISABLE_FEATURES), ["TranslateUI,InfiniteSessionRestore,Foo"]);
        assert_eq!(with_switch(&args, JS_FLAGS), ["--max-old-space-size=128 --expose-gc"]);
        assert!(args.iter().any(|a| a == "--force-device-scale-factor=1.5"));
        assert!(args.last().unwrap().starts_with("--app="));
    }

    #[test]
    fn toggles_off() {
        let cfg = BrowserConfig {
            app_mode:        false,
            disable_gpu:     false,
            ephemeral_cache: false,
            low_ram:         false,
            ..BrowserConfig::default()
        };
        let args = build_args(&cfg);
        assert_eq!(args.last().unwrap(), "https://photos.google.com/");
        assert!(args.iter().any(|a| a == "--enable-gpu-rasterization"));
        assert!(!args.iter().any(|a| a == "--disable-gpu"));
        assert!(!args.iter().any(|a| a.starts_with("--disk-cache")));
        assert!(with_switch(&args, JS_FLAGS).is_empty());
    }
}
