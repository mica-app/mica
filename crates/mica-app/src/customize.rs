//! The Customize drawer: a panel that hangs on the right edge of the main window with the
//! look settings people change most. It writes the same settings as the Settings window.

use std::cell::{Cell, OnceCell, RefCell};

use mica_core::spec::{self, Control, Pane};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;
use serde_json::Value;

use crate::guard;
use crate::theme::{color, pal};
use crate::ui::{flip, label, pill_button, rect};

const WIDTH: f64 = 340.0;
const ROW: f64 = 72.0;
const IDS: [&str; 7] = [
    "layout_preset",
    "theme",
    "appearance",
    "accent",
    "app_icon",
    "density",
    "videos_per_row",
];

pub struct Ivars {
    panel: OnceCell<Retained<NSPanel>>,
    owner: RefCell<Option<Retained<NSWindow>>>,
    labels: RefCell<Vec<(&'static str, Retained<NSTextField>)>>,
    closed: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaDrawerPanel"]
    struct DrawerPanel;

    impl DrawerPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel(&self, _s: Option<&AnyObject>) {
            guard(close_current)
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaCustomize"]
    #[ivars = Ivars]
    struct Drawer;

    unsafe impl NSObjectProtocol for Drawer {}

    impl Drawer {
        #[unsafe(method(changed:))]
        fn changed(&self, sender: Option<&NSControl>) {
            guard(|| {
                if let Some(c) = sender {
                    self.apply(c);
                }
            })
        }

        #[unsafe(method(done:))]
        fn done(&self, _s: Option<&AnyObject>) {
            guard(close_current)
        }

        #[unsafe(method(more:))]
        fn more(&self, _s: Option<&AnyObject>) {
            guard(|| {
                close_current();
                crate::settings::show(self.mtm(), Some(Pane::Appearance), None);
            })
        }

        #[unsafe(method(looks:))]
        fn looks(&self, _s: Option<&AnyObject>) {
            guard(|| {
                close_current();
                crate::themestore::toggle(self.mtm());
            })
        }

        #[unsafe(method(redraw:))]
        fn redraw(&self, _s: Option<&AnyObject>) {
            guard(|| self.build())
        }
    }
);

thread_local! {
    static CURRENT: RefCell<Option<Retained<Drawer>>> = const { RefCell::new(None) };
}

fn close_current() {
    let d = CURRENT.with(|c| c.borrow_mut().take());
    if let Some(d) = d {
        d.close();
    }
}

/// The top bar's Customize button: open the drawer, or close it if it is open.
pub fn toggle(mtm: MainThreadMarker) {
    if CURRENT.with(|c| c.borrow().is_some()) {
        close_current();
        return;
    }
    let mut main = None;
    crate::with_app(|d| main = d.ivars().window.get().cloned());
    let Some(owner) = main else { return };
    let d: Retained<Drawer> = {
        let this = Drawer::alloc(mtm).set_ivars(Ivars {
            panel: OnceCell::new(),
            owner: RefCell::new(Some(owner.clone())),
            labels: RefCell::new(Vec::new()),
            closed: Cell::new(false),
        });
        unsafe { msg_send![super(this), init] }
    };
    let f = owner.frame();
    let panel: Retained<DrawerPanel> = unsafe {
        msg_send![
            DrawerPanel::alloc(mtm),
            initWithContentRect: rect(f.origin.x + f.size.width - WIDTH, f.origin.y, WIDTH, f.size.height - 52.0),
            styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    unsafe { panel.setReleasedWhenClosed(false) };
    crate::hover::attach(mtm, &panel);
    panel.setHasShadow(true);
    panel.setAccessibilityLabel(Some(ns_string!("Customize")));
    let _ = d.ivars().panel.set(Retained::into_super(panel.clone()));
    d.build();
    unsafe { owner.addChildWindow_ordered(&panel, NSWindowOrderingMode::Above) };
    if std::env::var_os("MICA_TEST_WINDOW").is_none() {
        panel.makeKeyAndOrderFront(None);
    } else {
        println!("MICA_CUSTOMIZE_WINDOW_ID={}", panel.windowNumber());
    }
    CURRENT.with(|c| *c.borrow_mut() = Some(d));
}

/// Redraw the open drawer (after a theme was applied from the gallery).
pub fn redraw_open() {
    CURRENT.with(|c| {
        if let Some(d) = c.borrow().as_ref() {
            // SAFETY: `redraw:` is defined on the drawer and takes one object.
            unsafe { d.performSelector_withObject_afterDelay(sel!(redraw:), None, 0.25) };
        }
    });
}

#[cfg(any(debug_assertions, feature = "test-hooks"))]
pub fn test_open(mtm: MainThreadMarker) {
    if std::env::var_os("MICA_TEST_CUSTOMIZE").is_some() {
        toggle(mtm);
    }
}

impl Drawer {
    fn build(&self) {
        let Some(panel) = self
            .ivars()
            .panel
            .get()
            .filter(|_| !self.ivars().closed.get())
        else {
            return;
        };
        let mtm = self.mtm();
        let p = pal();
        let h = panel.frame().size.height;
        let root = flip(mtm, Some(p.bg), 0.0);
        root.setFrame(rect(0.0, 0.0, WIDTH, h));
        let rule = flip(mtm, Some(p.line), 0.0);
        rule.setFrame(rect(0.0, 0.0, 1.0, h));
        root.addSubview(&rule);
        let t = label(mtm, "Customize", 18.0, true, p.ink);
        t.setFrame(rect(20.0, 20.0, 200.0, 24.0));
        root.addSubview(&t);
        let me: Option<&AnyObject> = Some(self.as_ref());
        let done = pill_button(mtm, "Done", me, sel!(done:), false);
        done.setFrame(rect(WIDTH - 20.0 - 72.0, 16.0, 72.0, 32.0));
        done.setAccessibilityLabel(Some(ns_string!("Close Customize")));
        root.addSubview(&done);
        self.ivars().labels.borrow_mut().clear();
        let mut y = 64.0;
        let tl = label(mtm, "Look", 14.0, true, p.ink);
        tl.setFrame(rect(20.0, y, WIDTH - 120.0, 18.0));
        root.addSubview(&tl);
        let (look, _) = mica_core::looks::current_summary(&crate::state::settings());
        let now = label(mtm, &look, 13.0, false, p.mute);
        now.setFrame(rect(20.0, y + 22.0, WIDTH - 140.0, 18.0));
        root.addSubview(&now);
        let all = pill_button(mtm, "Looks…", me, sel!(looks:), false);
        all.setFrame(rect(WIDTH - 20.0 - 88.0, y - 4.0, 88.0, 32.0));
        all.setAccessibilityLabel(Some(ns_string!("Browse Looks")));
        root.addSubview(&all);
        y += 64.0;
        for id in IDS {
            let Some(s) = spec::find(id) else { continue };
            let Some(key) = s.key else { continue };
            let cur = crate::state::settings().get_raw(key);
            let l = label(mtm, s.title, 14.0, true, p.ink);
            l.setFrame(rect(20.0, y, WIDTH - 40.0, 18.0));
            root.addSubview(&l);
            let ctl: Retained<NSControl> = match s.control {
                Control::Choice(opts) => {
                    let pop = NSPopUpButton::initWithFrame_pullsDown(
                        NSPopUpButton::alloc(mtm),
                        rect(20.0, y + 26.0, WIDTH - 40.0, 26.0),
                        false,
                    );
                    let sel_val = cur.as_ref().and_then(|v| v.as_str()).unwrap_or_default();
                    for (j, (v, lbl)) in opts.iter().enumerate() {
                        pop.addItemWithTitle(&NSString::from_str(lbl));
                        if *v == sel_val {
                            pop.selectItemAtIndex(j as isize);
                        }
                    }
                    Retained::into_super(Retained::into_super(pop))
                }
                Control::Stepper { min, max } => {
                    let st = NSStepper::new(mtm);
                    st.setFrame(rect(WIDTH - 20.0 - 19.0, y + 22.0, 19.0, 28.0));
                    st.setMinValue(min as f64);
                    st.setMaxValue(max as f64);
                    let n = cur.and_then(|v| v.as_u64()).unwrap_or(min as u64);
                    st.setIntegerValue(n as isize);
                    let val = label(mtm, &n.to_string(), 14.0, false, p.ink);
                    val.setAlignment(NSTextAlignment::Right);
                    val.setFrame(rect(WIDTH - 20.0 - 60.0, y + 28.0, 36.0, 18.0));
                    root.addSubview(&val);
                    self.ivars().labels.borrow_mut().push((s.id, val));
                    Retained::into_super(st)
                }
                _ => continue,
            };
            unsafe { ctl.setTarget(me) };
            unsafe { ctl.setAction(Some(sel!(changed:))) };
            ctl.setIdentifier(Some(&NSString::from_str(s.id)));
            ctl.setAccessibilityLabel(Some(&NSString::from_str(s.title)));
            root.addSubview(&ctl);
            y += ROW;
        }
        let more = pill_button(mtm, "More settings", me, sel!(more:), false);
        more.setFrame(rect(20.0, y + 8.0, WIDTH - 40.0, 34.0));
        root.addSubview(&more);
        panel.setBackgroundColor(Some(&color(p.bg)));
        panel.setContentView(Some(&root));
    }

    fn apply(&self, c: &NSControl) {
        let Some(s) = c.identifier().and_then(|i| spec::find(&i.to_string())) else {
            return;
        };
        let Some(key) = s.key else { return };
        let value = match s.control {
            Control::Choice(opts) => c
                .downcast_ref::<NSPopUpButton>()
                .and_then(|p| opts.get(p.indexOfSelectedItem() as usize))
                .map(|(v, _)| Value::from(*v)),
            Control::Stepper { .. } => Some(Value::from(c.integerValue().max(0) as u64)),
            _ => None,
        };
        let Some(value) = value else { return };
        if !crate::settings::write_setting(key, &value) {
            return;
        }
        if key == "layout_preset" {
            unsafe { self.performSelector_withObject_afterDelay(sel!(redraw:), None, 0.25) };
        }
        if let Some(n) = value.as_u64()
            && let Some((_, l)) = self
                .ivars()
                .labels
                .borrow()
                .iter()
                .find(|(i, _)| *i == s.id)
        {
            l.setStringValue(&NSString::from_str(&n.to_string()));
        }
        if matches!(key, "theme" | "appearance" | "accent") {
            // The main window sets the new palette on its own turn; redraw after it.
            unsafe { self.performSelector_withObject_afterDelay(sel!(redraw:), None, 0.25) };
        }
    }

    fn close(&self) {
        if self.ivars().closed.replace(true) {
            return;
        }
        if let Some(p) = self.ivars().panel.get() {
            if let Some(o) = self.ivars().owner.borrow_mut().take() {
                o.removeChildWindow(p);
                o.makeKeyAndOrderFront(None);
            }
            p.orderOut(None);
        }
    }
}
