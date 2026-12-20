//! New-upload alerts: when the subscription refresh finds a video from a channel whose
//! bell is on, a local notification names the channel and the title; clicking it opens
//! the video. Permission is asked for only when a bell is turned on, never at launch.
//! Test copies (`test-hooks`) never touch the notification centre: they log instead.

use mica_core::settings::{BellChannels, NotificationsBell, PrivateSession};
use mica_core::words;

use crate::state;

/// At most this many notifications for one refresh; a long absence must not flood.
const MAX_PER_REFRESH: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Alert {
    pub video_id: String,
    pub channel_id: String,
    pub channel: String,
    pub title: String,
}

/// Whether this channel's bell is on.
pub(crate) fn is_belled(channel_id: &str) -> bool {
    words::lines(&state::get::<BellChannels>())
        .iter()
        .any(|c| c == channel_id)
}

/// The alerts that may be shown: only belled channels, only when the master switch is on,
/// never in Incognito or while Lock in covers the app.
fn due(alerts: Vec<Alert>, bells: &str, master: bool, private: bool, locked: bool) -> Vec<Alert> {
    if !master || private || locked {
        return Vec::new();
    }
    let bells = words::lines(bells);
    alerts
        .into_iter()
        .filter(|a| bells.contains(&a.channel_id))
        .take(MAX_PER_REFRESH)
        .collect()
}

/// Called off the main thread by the feed refresh with the videos it found new.
pub(crate) fn post(alerts: Vec<Alert>) {
    if alerts.is_empty() {
        return;
    }
    let alerts = due(
        alerts,
        &state::get::<BellChannels>(),
        state::get::<NotificationsBell>(),
        state::get::<PrivateSession>(),
        crate::lockin::covers(mica_core::lock::What::App),
    );
    for a in alerts {
        show(&a);
    }
}

/// A bell was switched on or off for a channel. The first one switches the master
/// "Notify about new uploads" setting on and asks the system for permission.
pub(crate) fn set_bell(channel_id: &str, on: bool) {
    let s = state::settings();
    let next = words::toggled(&s.get::<BellChannels>(), channel_id, on);
    s.set::<BellChannels>(next);
    if on {
        if !s.get::<NotificationsBell>() {
            s.set::<NotificationsBell>(true);
        }
        ask_permission();
    }
}

// Test copies never load the framework's centre; the crate is linked all the same.
#[cfg(feature = "test-hooks")]
use objc2_user_notifications as _;

#[cfg(feature = "test-hooks")]
fn show(a: &Alert) {
    eprintln!(
        "mica: would notify: {} - {} ({})",
        a.channel, a.title, a.video_id
    );
}

#[cfg(feature = "test-hooks")]
fn ask_permission() {
    eprintln!("mica: would ask for notification permission");
}

#[cfg(feature = "test-hooks")]
pub(crate) fn install() {}

#[cfg(not(feature = "test-hooks"))]
pub(crate) use real::{ask_permission, install, show};

#[cfg(not(feature = "test-hooks"))]
mod real {
    use super::Alert;
    use block2::RcBlock;
    use mica_core::settings::{BellChannels, NotificationSound};
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2::{MainThreadOnly, define_class, msg_send};
    use objc2_foundation::{NSBundle, NSError, NSObject, NSObjectProtocol, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
        UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
        UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };

    use crate::state;

    const PREFIX: &str = "mica.upload.";

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "MicaNotificationDelegate"]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl UNUserNotificationCenterDelegate for Delegate {
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _c: &UNUserNotificationCenter,
                _n: &UNNotification,
                done: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                done.call((UNNotificationPresentationOptions::Banner,));
            }

            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(
                &self,
                _c: &UNUserNotificationCenter,
                r: &UNNotificationResponse,
                done: &block2::DynBlock<dyn Fn()>,
            ) {
                let id = r.notification().request().identifier().to_string();
                if let Some(v) = id.strip_prefix(PREFIX) {
                    let url = format!("https://www.youtube.com/watch?v={v}");
                    crate::on_main(move |d| {
                        d.open_intake_str(&url);
                    });
                }
                done.call(());
            }
        }
    );

    /// The notification centre exists only for a real app bundle; a bare binary would
    /// raise an exception on first use.
    fn bundled() -> bool {
        NSBundle::mainBundle().bundleIdentifier().is_some()
    }

    /// Make Mica the centre's delegate so clicks reach us. Only when a bell exists, so
    /// people who never use the feature load nothing.
    pub(crate) fn install() {
        if !bundled() || mica_core::words::lines(&state::get::<BellChannels>()).is_empty() {
            return;
        }
        let Some(mtm) = objc2::MainThreadMarker::new() else {
            return;
        };
        thread_local! {
            static KEEP: std::cell::RefCell<Option<Retained<Delegate>>> = const { std::cell::RefCell::new(None) };
        }
        KEEP.with_borrow_mut(|k| {
            if k.is_none() {
                // SAFETY: `init` on a freshly allocated object of this class.
                let d: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(mtm), init] };
                UNUserNotificationCenter::currentNotificationCenter()
                    .setDelegate(Some(ProtocolObject::from_ref(&*d)));
                *k = Some(d);
            }
        });
    }

    /// Ask the system (it shows its prompt only the first time).
    pub(crate) fn ask_permission() {
        if !bundled() {
            return;
        }
        install();
        let block = RcBlock::new(|granted: objc2::runtime::Bool, _e: *mut NSError| {
            if !granted.as_bool() {
                crate::on_main(|d| {
                    d.toast("Notifications are off for Mica. Turn them on in System Settings.");
                });
            }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                &block,
            );
    }

    pub(crate) fn show(a: &Alert) {
        if !bundled() {
            return;
        }
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&a.channel));
        content.setBody(&NSString::from_str(&a.title));
        if state::get::<NotificationSound>() {
            content.setSound(Some(&UNNotificationSound::defaultSound()));
        }
        let req = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&format!("{PREFIX}{}", a.video_id)),
            &content,
            None,
        );
        UNUserNotificationCenter::currentNotificationCenter()
            .addNotificationRequest_withCompletionHandler(&req, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alert(ch: &str) -> Alert {
        Alert {
            video_id: "v".into(),
            channel_id: ch.into(),
            channel: "C".into(),
            title: "T".into(),
        }
    }

    #[test]
    fn only_belled_channels_with_the_switch_on() {
        let all = vec![alert("UCa"), alert("UCb")];
        let got = due(all.clone(), "UCb", true, false, false);
        assert_eq!(got, vec![alert("UCb")]);
        assert!(due(all.clone(), "UCb", false, false, false).is_empty());
        assert!(due(all.clone(), "", true, false, false).is_empty());
    }

    #[test]
    fn incognito_and_lock_in_silence_everything() {
        let all = vec![alert("UCa")];
        assert!(due(all.clone(), "UCa", true, true, false).is_empty());
        assert!(due(all, "UCa", true, false, true).is_empty());
    }

    #[test]
    fn a_long_absence_is_capped() {
        let all = (0..9).map(|_| alert("UCa")).collect();
        assert_eq!(due(all, "UCa", true, false, false).len(), MAX_PER_REFRESH);
    }
}
