//! What the screens do by themselves when the network is back (see `netwatch.rs`).

use super::*;

impl Delegate {
    /// A page that failed shows its Retry button: it is pressed for the person. The video's
    /// own error, failed pictures and comments try again too.
    pub(crate) fn network_back(&self) {
        eprintln!("mica: network is back");
        if !self.views().retry.isHidden() {
            self.refresh();
        }
        crate::playback::retry_if_offline();
        self.retry_failed_pictures();
        self.retry_comments();
    }
}
