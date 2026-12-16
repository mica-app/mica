//! The one rule for whether Mica may store something about what the user watches or
//! searches. Every writer (history, progress, searches, Shorts, page store, picture
//! store, prediction, add-on answers, error log) asks here.

use crate::Settings;
use crate::settings::{HistoryPaused, PrivateSession};

/// False in a private session or while history is paused.
pub fn remembers(private_session: bool, history_paused: bool) -> bool {
    !private_session && !history_paused
}

/// [`remembers`] with the current settings.
pub fn may_remember(s: &Settings) -> bool {
    remembers(s.get::<PrivateSession>(), s.get::<HistoryPaused>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::MemoryBackend;

    #[test]
    fn only_a_normal_session_remembers() {
        assert!(remembers(false, false));
        assert!(!remembers(true, false));
        assert!(!remembers(false, true));
        assert!(!remembers(true, true));
    }

    #[test]
    fn follows_the_settings() {
        let s = Settings::new(MemoryBackend::default());
        assert!(may_remember(&s));
        s.set::<PrivateSession>(true);
        assert!(!may_remember(&s));
        s.set::<PrivateSession>(false);
        s.set::<HistoryPaused>(true);
        assert!(!may_remember(&s));
    }
}
