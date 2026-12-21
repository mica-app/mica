//! Profiles: the card in Settings, the button at the bottom of the side bar and the one way
//! to switch. A switch happens in place: the database and settings are swapped and every
//! cache of the old profile is emptied (`Delegate::enter_profile`), in the same window.
//! Nothing here holds a RefCell borrow across a menu or a dialog.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::profiles::{self, COLOURS, Profile};
use crate::theme::{color, pal};
use crate::ui::{Delegate, Entry, FlipView, flip, label, pill_button, rect, wrapping};
use crate::{guard, lockin};

const PAD: f64 = 24.0;
const ROW_H: f64 = 64.0;
const NARROW: f64 = 640.0;
const DOT: f64 = 18.0;

thread_local! {
    static TARGET: RefCell<Option<Retained<Target>>> = const { RefCell::new(None) };
    /// The profile list as the screens last read it, so layout never touches the disk.
    static LISTED: RefCell<Option<profiles::Registry>> = const { RefCell::new(None) };
}

static SWITCHING: AtomicBool = AtomicBool::new(false);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaProfileTarget"]
    pub struct Target;

    impl Target {
        /// The button at the bottom of the bar.
        #[unsafe(method(profileMenu:))]
        fn profile_menu(&self, b: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = b {
                    menu(self.mtm(), b);
                }
            })
        }

        #[unsafe(method(switchTo:))]
        fn switch_clicked(&self, b: Option<&NSButton>) {
            guard(|| {
                if let Some(p) = b.and_then(|b| nth(b.tag())) {
                    switch_to(&p.id);
                }
            })
        }

        #[unsafe(method(renameProfile:))]
        fn rename_clicked(&self, b: Option<&NSButton>) {
            guard(|| {
                if let Some(p) = b.and_then(|b| nth(b.tag())) {
                    rename(self.mtm(), &p.id);
                }
            })
        }

        #[unsafe(method(removeProfile:))]
        fn remove_clicked(&self, b: Option<&NSButton>) {
            guard(|| {
                if let Some(p) = b.and_then(|b| nth(b.tag())) {
                    remove(self.mtm(), &p.id);
                }
            })
        }

        #[unsafe(method(profileColour:))]
        fn colour_clicked(&self, b: Option<&NSButton>) {
            guard(|| {
                let Some(t) = b.map(|b| b.tag()) else { return };
                let (row, col) = (t / 16, t % 16);
                if let (Some(p), Some(c)) = (nth(row), COLOURS.get(col as usize)) {
                    set_colour(&p.id, c);
                }
            })
        }

        #[unsafe(method(addProfile:))]
        fn add_clicked(&self, _b: Option<&AnyObject>) {
            guard(|| add(self.mtm(), false))
        }
    }
);

/// The target of the bar button and the card's buttons.
pub(crate) fn target(mtm: MainThreadMarker) -> Retained<Target> {
    TARGET.with_borrow_mut(|t| {
        t.get_or_insert_with(|| {
            // SAFETY: `init` on a freshly allocated object of this class.
            unsafe { msg_send![Target::alloc(mtm), init] }
        })
        .clone()
    })
}

fn listed() -> profiles::Registry {
    if let Some(r) = LISTED.with_borrow(Clone::clone) {
        return r;
    }
    let r = profiles::registry();
    LISTED.with_borrow_mut(|l| *l = Some(r.clone()));
    r
}

/// Read the list again from disk, after a change.
fn reload() {
    LISTED.with_borrow_mut(|l| *l = Some(profiles::registry()));
}

fn nth(i: isize) -> Option<Profile> {
    usize::try_from(i)
        .ok()
        .and_then(|i| listed().profiles.get(i).cloned())
}

/// The profile in use. The bar always shows its button, so "New profile…" can be found.
pub(crate) fn bar_profile() -> Option<Profile> {
    listed().get(&profiles::active_id()).cloned()
}

fn accent(colour: &str) -> (u32, u32) {
    let all = &crate::theme::tokens::ACCENTS;
    let a = all.iter().find(|a| a.name == colour).unwrap_or(&all[0]);
    (a.acc, a.on_acc)
}

/// A circle in the profile's colour with its initial.
pub(crate) fn avatar(mtm: MainThreadMarker, p: &Profile, size: f64) -> Retained<FlipView> {
    let (acc, on) = accent(&p.colour);
    let v = flip(mtm, Some(acc), size / 2.0);
    let t = label(mtm, &profiles::initial(&p.name), size * 0.5, true, on);
    t.setAlignment(NSTextAlignment::Center);
    let lh = (size * 0.5 * 1.3).ceil();
    t.setFrame(rect(0.0, ((size - lh) / 2.0).floor(), size, lh));
    v.addSubview(&t);
    v.setFrame(rect(0.0, 0.0, size, size));
    v.setAccessibilityElement(false);
    v
}

// ---- The bar's menu ----

fn menu(mtm: MainThreadMarker, button: &NSButton) {
    let reg = listed();
    let active = profiles::active_id();
    let mut list: Vec<Entry> = reg
        .profiles
        .iter()
        .map(|p| {
            let id = p.id.clone();
            Entry::item(p.name.clone(), p.id == active, move || switch_to(&id))
        })
        .collect();
    list.push(Entry::Sep);
    list.push(Entry::item("New profile…".into(), false, move || {
        add(mtm, true)
    }));
    list.push(Entry::item("Manage profiles…".into(), false, move || {
        crate::settings::show_section(mtm, crate::settings::Section::Profiles)
    }));
    let at = NSPoint::new(button.frame().size.width + 4.0, button.frame().size.height);
    crate::ui::popup(mtm, &list, button, at);
}

// ---- Dialogs (a hidden test window answers from the environment) ----

#[cfg(feature = "test-hooks")]
fn test_dialogs() -> bool {
    // MICA_TEST_MODAL=1 runs the real alert (hidden, answered by a timer) instead.
    std::env::var_os("MICA_TEST_WINDOW").is_some() && std::env::var_os("MICA_TEST_MODAL").is_none()
}

/// Test builds: keep a real dialog hidden and end it after a second: an alert with its
/// first button, a file panel as cancelled.
#[cfg(feature = "test-hooks")]
fn test_modal(w: &objc2_app_kit::NSWindow, f: Option<&NSTextField>, code: isize) {
    if std::env::var_os("MICA_TEST_MODAL").is_none() {
        return;
    }
    w.setLevel(crate::TEST_LEVEL);
    if let Some(f) = f {
        f.setStringValue(&NSString::from_str("Modal"));
    }
    let block = block2::RcBlock::new(move |_t: std::ptr::NonNull<objc2_foundation::NSTimer>| {
        if let Some(mtm) = MainThreadMarker::new() {
            NSApplication::sharedApplication(mtm).stopModalWithCode(code);
        }
    });
    let t = unsafe {
        objc2_foundation::NSTimer::timerWithTimeInterval_repeats_block(1.0, false, &block)
    };
    unsafe {
        objc2_foundation::NSRunLoop::currentRunLoop()
            .addTimer_forMode(&t, objc2_foundation::NSRunLoopCommonModes)
    };
}

/// `runModal` for every alert: a hidden test window answers with the first button, or with
/// `MICA_TEST_MODAL=1` shows the real alert hidden and presses it after a second.
pub(crate) fn run_alert(a: &NSAlert) -> isize {
    #[cfg(feature = "test-hooks")]
    {
        if std::env::var_os("MICA_TEST_MODAL").is_some() {
            test_modal(&a.window(), None, NSAlertFirstButtonReturn);
        } else if std::env::var_os("MICA_TEST_WINDOW").is_some() {
            eprintln!(
                "test: dialog {:?} answered with its first button",
                a.messageText()
            );
            return NSAlertFirstButtonReturn;
        }
    }
    a.runModal()
}

/// The same for open and save panels, which a hidden test cannot fill in: cancelled.
pub(crate) fn run_panel(p: &objc2_app_kit::NSSavePanel) -> isize {
    #[cfg(feature = "test-hooks")]
    {
        if std::env::var_os("MICA_TEST_MODAL").is_some() {
            test_modal(p, None, objc2_app_kit::NSModalResponseCancel);
        } else if std::env::var_os("MICA_TEST_WINDOW").is_some() {
            eprintln!("test: file panel cancelled");
            return objc2_app_kit::NSModalResponseCancel;
        }
    }
    p.runModal()
}

/// A name from the person. Nothing may be borrowed when this runs.
fn ask_name(mtm: MainThreadMarker, title: &str, ok: &str, initial: &str) -> Option<String> {
    #[cfg(feature = "test-hooks")]
    if test_dialogs() {
        let name = std::env::var("MICA_TEST_PROFILE_NAME").unwrap_or_else(|_| "Test".into());
        eprintln!("test: dialog {title:?} answered {name:?}");
        return Some(name);
    }
    let a = NSAlert::new(mtm);
    a.setMessageText(&NSString::from_str(title));
    a.addButtonWithTitle(&NSString::from_str(ok));
    a.addButtonWithTitle(&NSString::from_str("Cancel"));
    let f = NSTextField::new(mtm);
    f.setFrame(rect(0.0, 0.0, 280.0, 24.0));
    f.setStringValue(&NSString::from_str(initial));
    f.setPlaceholderString(Some(&NSString::from_str("Profile name")));
    f.setAccessibilityLabel(Some(&NSString::from_str("Profile name")));
    a.setAccessoryView(Some(&f));
    a.window().setInitialFirstResponder(Some(&f));
    #[cfg(feature = "test-hooks")]
    test_modal(&a.window(), Some(&f), NSAlertFirstButtonReturn);
    #[cfg(feature = "test-hooks")]
    eprintln!("test: name dialog opening");
    let answer = a.runModal();
    #[cfg(feature = "test-hooks")]
    eprintln!("test: name dialog closed with {answer:?}");
    if answer != NSAlertFirstButtonReturn {
        return None;
    }
    profiles::clean_name(&f.stringValue().to_string())
}

fn confirm_remove(mtm: MainThreadMarker, p: &Profile) -> bool {
    #[cfg(feature = "test-hooks")]
    if test_dialogs() {
        eprintln!("test: dialog remove {:?} answered yes", p.name);
        return true;
    }
    let a = NSAlert::new(mtm);
    a.setMessageText(&NSString::from_str(&format!(
        "Remove the profile \"{}\"?",
        p.name
    )));
    a.setInformativeText(&NSString::from_str(
        "Its history, searches, subscriptions, playlists, Watch later, Home rows, look, Lock in \
         and saved pictures move to the Trash. They stay readable there until the Trash is emptied. \
         Nothing of the other profiles changes.",
    ));
    a.addButtonWithTitle(&NSString::from_str("Remove profile"));
    a.addButtonWithTitle(&NSString::from_str("Cancel"));
    a.runModal() == NSAlertFirstButtonReturn
}

// ---- Changes ----

fn changed(d: &Delegate) {
    reload();
    d.refresh_profile_item();
    crate::settings::profiles_changed();
}

fn say(text: &str) {
    crate::with_app(|d| d.toast(text));
}

/// Add a profile. From the bar's menu (`enter`) the person is taken into it at once.
fn add(mtm: MainThreadMarker, enter: bool) {
    if !unlocked(if enter {
        "switching profiles"
    } else {
        "adding a profile"
    }) {
        return;
    }
    let Some(name) = ask_name(mtm, "Add profile", "Add", "") else {
        return;
    };
    let mut reg = profiles::registry();
    let p = match reg.add(&name, None) {
        Ok(p) => p,
        Err(e) => return say(&e.to_string()),
    };
    if let Err(e) = profiles::commit(&reg) {
        return say(&e.to_string());
    }
    crate::with_app(changed);
    if enter {
        switch_to(&p.id);
    } else {
        say(&format!("Added {}", p.name));
    }
}

fn rename(mtm: MainThreadMarker, id: &str) {
    if !unlocked("renaming a profile") {
        return;
    }
    let Some(old) = listed().get(id).map(|p| p.name.clone()) else {
        return;
    };
    let Some(name) = ask_name(mtm, "Rename profile", "Rename", &old) else {
        return;
    };
    let mut reg = profiles::registry();
    if let Err(e) = reg
        .rename(id, &name)
        .map_err(|e| e.to_string())
        .and_then(|()| profiles::commit(&reg).map_err(|e| e.to_string()))
    {
        return say(&e);
    }
    crate::with_app(changed);
}

fn set_colour(id: &str, colour: &str) {
    if !unlocked("changing a profile") {
        return;
    }
    let mut reg = profiles::registry();
    if reg.set_colour(id, colour).is_ok() && profiles::commit(&reg).is_ok() {
        crate::with_app(changed);
    }
}

fn remove(mtm: MainThreadMarker, id: &str) {
    if !unlocked("removing a profile") {
        return;
    }
    let Some(p) = listed().get(id).cloned() else {
        return;
    };
    if p.id == profiles::FIRST || p.id == profiles::active_id() {
        return say(&if p.id == profiles::FIRST {
            profiles::Error::First
        } else {
            profiles::Error::Active
        }
        .to_string());
    }
    if !confirm_remove(mtm, &p) {
        return;
    }
    let Some(top) = profiles::active().map(|a| a.top.clone()) else {
        return;
    };
    match profiles::remove(&top, &p.id, &profiles::active_id(), profiles::move_to_trash) {
        Ok(_) => {
            crate::ytsync::delete_for_profile(&p.id);
            crate::spotlight::profile_removed(&p.id);
            crate::with_app(changed);
            say(&format!("Removed {}; its folder is in the Trash", p.name));
        }
        Err(e) => say(&e.to_string()),
    }
}

// ---- Switching ----

/// Whether Mica may leave this profile now. A lock must not be escapable by switching: a
/// lock over the whole app shows its own page, and a partial one has to be ended the way
/// it is always ended (Settings > Lock in).
fn switching_allowed() -> bool {
    unlocked("switching profiles")
}

/// Every change to profiles waits for the lock too: someone locked in must not be able to
/// remove another person's profile, and the way out is the same.
fn unlocked(what: &str) -> bool {
    crate::with_app_ref(|d| {
        if lockin::app_locked() {
            crate::lockpage::applied(d);
            d.toast(&format!("Locked in: {what} is off until the lock ends"));
            return false;
        }
        if lockin::active() {
            d.toast(&format!(
                "Locked in: end the lock in Settings > Lock in before {what}"
            ));
            return false;
        }
        true
    })
    .unwrap_or(false)
}

/// Leave this profile for `id` without leaving the process: stop what plays, make sure what
/// was written has reached the disk, carry the shared settings over, open the target's
/// database, swap it in, empty every cache of the old profile (`Delegate::enter_profile`
/// lists them) and show the new profile's Home in the same window.
pub(crate) fn switch_to(id: &str) {
    if id == profiles::active_id() || !profiles::valid_id(id) || !switching_allowed() {
        return;
    }
    if listed().get(id).is_none() {
        return say(&profiles::Error::Unknown.to_string());
    }
    if SWITCHING.swap(true, Ordering::AcqRel) {
        return;
    }
    crate::playback::stop();
    crate::playback::end_held_now();
    crate::shorts::stop();
    crate::downloads::reset();
    let id = id.to_owned();
    crate::runtime().spawn(async move {
        // The progress of what was playing is written by tasks that are still queued.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let target = id.clone();
        let done = tokio::task::spawn_blocking(move || prepare(&target)).await;
        crate::on_main(move |d| match done {
            Ok(Ok(store)) => finish(d, &id, store),
            _ => {
                SWITCHING.store(false, Ordering::Release);
                d.toast("Could not switch profiles");
            }
        });
    });
}

/// Off the main thread: flush this profile's database, open the target's (after a store
/// left by an earlier switch has closed) and bring the shared settings (and, for a profile
/// never entered, its starting markers) into it.
fn prepare(id: &str) -> Result<std::sync::Arc<mica_store::Store>, mica_store::StoreError> {
    let (Some(from), Some(a)) = (crate::startup::store(), profiles::active()) else {
        return Err(mica_store::StoreError::InvalidInput("profile"));
    };
    from.flush()?;
    let Some(dir) = profiles::dir_of(&a.top, id) else {
        return Err(mica_store::StoreError::InvalidInput("profile"));
    };
    profiles::make_private_dir(&dir)
        .map_err(|e| mica_store::StoreError::Io(e.kind().to_string()))?;
    crate::startup::wait_closed(std::time::Duration::from_secs(5));
    let db = dir.join("mica.db");
    let fresh = !db.exists();
    let to = mica_store::Store::open(&db)?;
    if fresh {
        profiles::seed(&from, &to)?;
    } else {
        profiles::sync_shared(&from, &to)?;
    }
    Ok(std::sync::Arc::new(to))
}

/// On the main thread: write the last things of the old profile, make the target the one in
/// use (and `last` in profiles.json), swap the database and settings, and enter it.
fn finish(d: &Delegate, id: &str, store: std::sync::Arc<mica_store::Store>) {
    // A private session ends with the profile, as it ended when Mica quit.
    crate::state::settings().set::<mica_core::settings::PrivateSession>(false);
    d.spaces_persist_now();
    crate::stats::flush();
    if let Some(old) = crate::startup::store()
        && old.flush().is_err()
    {
        eprintln!("mica: some changes may not have been saved");
    }
    if let Err(e) = profiles::enter(id) {
        SWITCHING.store(false, Ordering::Release);
        return d.toast(&e.to_string());
    }
    let (old_store, old_settings) = crate::startup::swap_profile(store);
    drop(old_settings);
    reload();
    d.enter_profile();
    d.refresh_profile_item();
    if let Some(old) = old_store {
        crate::startup::close_later(old);
    }
    eprintln!("mica: switched profile");
    SWITCHING.store(false, Ordering::Release);
}

// ---- The card ----

/// The Profiles card and its height.
pub(crate) fn build(mtm: MainThreadMarker, w: f64) -> (Retained<NSView>, f64) {
    reload();
    let p = pal();
    let reg = listed();
    let active = profiles::active_id();
    let me = target(mtm);
    let me: &AnyObject = &me;
    let root = flip(mtm, None, 0.0);
    crate::ui::searchbar::glass_layer(&root, 22.0);

    let t = label(mtm, "Profiles", 20.0, true, p.ink);
    t.setFrame(rect(PAD, 22.0, w - 2.0 * PAD, 26.0));
    root.addSubview(&t);
    let d = wrapping(
        mtm,
        "Each profile is like another person using Mica: its own history, suggestions, \
         searches, subscriptions, playlists, Home and look, and nothing of one shows in \
         another. Shortcuts are the same in all of them.",
        14.0,
        false,
        p.mute,
        0,
    );
    let dh = crate::ui::text_height(&d, w - 2.0 * PAD).ceil();
    d.setFrame(rect(PAD, 54.0, w - 2.0 * PAD, dh));
    root.addSubview(&d);

    let narrow = w < NARROW;
    let row_h = if narrow { ROW_H + 30.0 } else { ROW_H };
    let mut y = 54.0 + dh + 18.0;
    for (i, pr) in reg.profiles.iter().enumerate() {
        let tag = i as isize;
        let line = flip(mtm, Some(p.line), 0.0);
        line.setFrame(rect(PAD, y, w - 2.0 * PAD, 1.0));
        root.addSubview(&line);
        let av = avatar(mtm, pr, 36.0);
        av.setFrame(rect(PAD, y + 14.0, 36.0, 36.0));
        root.addSubview(&av);

        // Fixed columns from the right edge, so every row lines up: Remove, Rename, Switch.
        let can_remove = pr.id != profiles::FIRST && pr.id != active;
        let mut x = w - PAD;
        for (title, action, bw, shown) in [
            ("Remove", sel!(removeProfile:), 84.0, can_remove),
            ("Rename", sel!(renameProfile:), 84.0, true),
            ("Switch", sel!(switchTo:), 80.0, pr.id != active),
        ] {
            x -= bw;
            if shown {
                let b = pill_button(mtm, title, Some(me), action, false);
                b.setTag(tag);
                b.setFrame(rect(x, y + 16.0, bw, 32.0));
                b.setAccessibilityLabel(Some(&NSString::from_str(&format!("{title} {}", pr.name))));
                root.addSubview(&b);
            }
            x -= 8.0;
        }
        let name_x = PAD + 48.0;
        let (dots_x, dots_y) = if narrow {
            (name_x, y + 62.0)
        } else {
            (x - (COLOURS.len() as f64) * (DOT + 6.0) - 6.0, y + 23.0)
        };
        for (c, name) in COLOURS.iter().enumerate() {
            let (acc, _) = accent(name);
            let b = crate::ui::text_button(mtm, "", Some(me), sel!(profileColour:));
            b.setTag(tag * 16 + c as isize);
            b.setFrame(rect(dots_x + c as f64 * (DOT + 6.0), dots_y, DOT, DOT));
            b.setWantsLayer(true);
            let on = *name == pr.colour;
            if let Some(l) = b.layer() {
                l.setCornerRadius(DOT / 2.0);
                l.setBackgroundColor(Some(&color(acc).CGColor()));
                l.setBorderWidth(if on { 2.0 } else { 0.0 });
                l.setBorderColor(Some(&color(p.ink).CGColor()));
            }
            b.setAccessibilityLabel(Some(&NSString::from_str(&format!(
                "{name} for {}",
                pr.name
            ))));
            b.setAccessibilityRole(Some(unsafe { NSAccessibilityCheckBoxRole }));
            // SAFETY: a plain string value.
            unsafe {
                b.setAccessibilityValue(Some(&NSString::from_str(if on { "selected" } else { "" })))
            };
            root.addSubview(&b);
        }
        let text_w = if narrow {
            w - name_x - PAD
        } else {
            (dots_x - 14.0 - name_x).max(60.0)
        };
        let sub = if pr.id == active {
            "In use now"
        } else if pr.id == profiles::FIRST {
            "First profile"
        } else {
            ""
        };
        let n = label(mtm, &pr.name, 15.0, true, p.ink);
        let ny = if sub.is_empty() && !narrow {
            y + 22.0
        } else {
            y + 14.0
        };
        n.setFrame(rect(name_x, ny, text_w, 20.0));
        root.addSubview(&n);
        let s = label(mtm, sub, 12.0, false, p.mute);
        s.setFrame(rect(name_x, y + 34.0, text_w, 16.0));
        root.addSubview(&s);
        y += row_h;
    }
    let line = flip(mtm, Some(p.line), 0.0);
    line.setFrame(rect(PAD, y, w - 2.0 * PAD, 1.0));
    root.addSubview(&line);
    let add = pill_button(mtm, "Add profile", Some(me), sel!(addProfile:), true);
    add.setFrame(rect(PAD, y + 18.0, 120.0, 36.0));
    root.addSubview(&add);
    let h = y + 18.0 + 36.0 + PAD;
    root.setFrame(rect(0.0, 0.0, w, h));
    (Retained::into_super(root), h)
}

// ---- Test steps (MICA_TEST_STEPS) ----

/// `profile-menu`, `profile-add`, `profile-addswitch`, `profile-switch:N`, `profile-remove:N`,
/// `profile-rename:N`, `profile-colour:N:C`, `profile-settings`: N counts from the first profile.
/// `profile-seed:TAG` puts three videos in History and Continue watching, two searches and a
/// Watch later video named after TAG into the profile in use; `profile-report` logs the pid,
/// the profile in use and what its database holds.
#[cfg(feature = "test-hooks")]
pub(crate) fn test_step(d: &Delegate, step: &str) {
    let mtm = d.mtm();
    let mut parts = step.split(':');
    let what = parts.next().unwrap_or("");
    let n: Option<usize> = parts.next().and_then(|v| v.parse().ok());
    let id = n.and_then(|n| listed().profiles.get(n).map(|p| p.id.clone()));
    match (what, id) {
        ("profile-seed", _) => {
            let tag = step.split(':').nth(1).unwrap_or("T").to_owned();
            crate::state::write(move |s| {
                for i in 1..=3 {
                    let v = mica_store::VideoRow {
                        id: format!("{tag}seed{i:06}").chars().take(11).collect(),
                        title: format!("{tag} history video {i}"),
                        channel_title: Some(format!("{tag} channel")),
                        duration_s: Some(600),
                        ..Default::default()
                    };
                    s.add_history(&v, 120.0)?;
                    s.save_progress(&v.id, 120.0, 600.0)?;
                }
                s.record_search(&format!("{tag} search one"))?;
                s.record_search(&format!("{tag} search two"))?;
                Ok(())
            });
        }
        ("profile-report", _) => {
            let tag = step.split(':').nth(1).unwrap_or("").to_owned();
            let rows = crate::state::read_now(|s| {
                Ok((
                    s.history_profile(100)?.len(),
                    s.recent_searches("", 30)?,
                    s.watched_ids()?.len(),
                ))
            });
            let titles = crate::state::read_now(|s| {
                Ok(s.history_profile(100)?
                    .into_iter()
                    .map(|r| r.title)
                    .collect::<Vec<_>>())
            });
            eprintln!(
                "test: profile-report {tag} pid={} active={} history={:?} searches={:?} titles={:?}",
                std::process::id(),
                profiles::active_id(),
                rows.as_ref().map(|r| r.0),
                rows.as_ref().map(|r| r.1.clone()),
                titles,
            );
        }
        ("profile-menu", _) => {
            if let Some(b) = d.profile_button() {
                menu(mtm, &b);
            } else {
                eprintln!("test: no profile button");
            }
        }
        ("profile-add", _) => add(mtm, false),
        ("profile-addswitch", _) => add(mtm, true),
        ("profile-settings", _) => {
            crate::settings::show_section(mtm, crate::settings::Section::Profiles)
        }
        ("profile-switch", Some(id)) => switch_to(&id),
        ("profile-remove", Some(id)) => remove(mtm, &id),
        ("profile-rename", Some(id)) => rename(mtm, &id),
        ("profile-colour", Some(id)) => {
            let c = parts.next().and_then(|c| c.parse::<usize>().ok());
            if let Some(c) = c.and_then(|c| COLOURS.get(c)) {
                set_colour(&id, c);
            }
        }
        _ => eprintln!("test: unknown profile step {step}"),
    }
}
