
pub fn select_custom_option<'a>(options: &'a std::collections::HashMap<String, String>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| options.get(*key).map(|value| value.as_str()))
}

/// How much the decoding backends print to stderr on their own (FFmpeg logs
/// there directly, bypassing the `log` crate). Applies process-wide.
pub fn set_backend_log_level(level: log::LevelFilter) {
    #[cfg(feature = "ffmpeg")]
    {
        use ffmpeg_next::util::log::Level;
        ffmpeg_next::util::log::set_level(match level {
            log::LevelFilter::Off => Level::Quiet,
            log::LevelFilter::Error => Level::Error,
            log::LevelFilter::Warn => Level::Warning,
            log::LevelFilter::Info => Level::Info,
            log::LevelFilter::Debug => Level::Verbose,
            log::LevelFilter::Trace => Level::Debug,
        });
    }
    #[cfg(not(feature = "ffmpeg"))]
    let _ = level;
}
