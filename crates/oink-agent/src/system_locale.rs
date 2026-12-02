//! Preferred UI language for platforms without a native locale API.
//!
//! Reads the usual POSIX locale variables and strips the codeset/modifier so
//! `zh_CN.UTF-8` and `zh-CN` resolve identically.

/// First preferred message locale, e.g. `zh_CN` or `en_US`.
pub fn preferred_language() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|key| std::env::var(key).ok())
        .filter(|value| !value.is_empty() && value != "C" && value != "POSIX")
        .map(|value| {
            value
                .split('.')
                .next()
                .unwrap_or(&value)
                .split('@')
                .next()
                .unwrap_or(&value)
                .to_string()
        })
        .unwrap_or_default()
}
