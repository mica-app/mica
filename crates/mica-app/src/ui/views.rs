//! The Objective-C classes of the main window (views, the grid, the card item).

use super::*;

define_class!(
    /// Flipped (top-left origin) plain view; layer-backed when it needs a fill.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaFlipView"]
    pub struct FlipView;

    impl FlipView {
        /// Test windows are never in front, so their cards take the first click.
        #[cfg(feature = "test-hooks")]
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            std::env::var_os("MICA_TEST_WINDOW").is_some()
        }

        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

define_class!(
    /// The window's content view: mouse buttons 4 and 5 and swipes go back and forward.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaRootView"]
    pub struct RootView;

    impl RootView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            guard(|| match event.buttonNumber() {
                3 => crate::with_app(|d| d.go(-1)),
                4 => crate::with_app(|d| d.go(1)),
                _ => {}
            })
        }

        /// Esc goes back, like ⌘[.
        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _s: Option<&AnyObject>) {
            guard(|| crate::with_app(|d| d.go(-1)))
        }

        #[unsafe(method(swipeWithEvent:))]
        fn swipe(&self, event: &NSEvent) {
            guard(|| {
                let dx = event.deltaX();
                if dx > 0.0 {
                    crate::with_app(|d| d.go(-1));
                } else if dx < 0.0 {
                    crate::with_app(|d| d.go(1));
                }
            })
        }
    }
);

define_class!(
    /// Flipped view that never takes mouse events, so an icon inside a button or row
    /// lets the click through.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaIconView"]
    pub struct IconView;

    impl IconView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

define_class!(
    /// The video grid: Return opens the selected card (arrow keys only move).
    #[unsafe(super(NSCollectionView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaGridView"]
    pub struct GridView;

    impl GridView {
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            guard(|| {
                // SAFETY: the superclass implements this method with this signature.
                let _: () = unsafe { msg_send![super(self), mouseUp: event] };
                if let Some(ci) = super::PRESSED.take() {
                    crate::with_app(|d| d.open_card_slot(ci));
                }
            })
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            guard(|| {
                // 36 Return, 76 Enter.
                if matches!(event.keyCode(), 36 | 76) {
                    let sel = self.selectionIndexPaths();
                    if let Some(p) = sel.anyObject() {
                        let i = p.item() as usize;
                        crate::with_app(|d| d.open_card_slot(i));
                        return;
                    }
                }
                // SAFETY: the superclass implements this method with this signature.
                let _: () = unsafe { msg_send![super(self), keyDown: event] };
            })
        }
    }
);

define_class!(
    /// Home's Shorts shelf: one full-width grid item holding a horizontal row of cards.
    #[unsafe(super(NSCollectionViewItem))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaShelfItem"]
    pub struct ShelfItem;

    impl ShelfItem {
        #[unsafe(method(loadView))]
        fn load_view(&self) {
            guard(|| self.setView(&flip(self.mtm(), None, 0.0)))
        }
    }
);

define_class!(
    /// A card's root view: re-lays out its subviews whenever the grid resizes it.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaCardView"]
    pub struct CardView;

    impl CardView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(resizeSubviewsWithOldSize:))]
        fn resize_subviews(&self, _old: NSSize) {
            guard(|| layout_card(self))
        }
    }
);

define_class!(
    /// One video card. Subviews by index: 0 thumbnail (badge inside), 1 avatar, 2 title,
    /// 3 channel, 4 meta, 5 channel link (transparent button over the channel name).
    #[unsafe(super(NSCollectionViewItem))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaCardItem"]
    pub struct CardItem;

    impl CardItem {
        #[unsafe(method(loadView))]
        fn load_view(&self) {
            guard(|| self.setView(&build_card(self.mtm())))
        }

        #[unsafe(method(setSelected:))]
        fn set_selected(&self, selected: bool) {
            guard(|| {
                // SAFETY: the superclass implements this method with this signature.
                let _: () = unsafe { msg_send![super(self), setSelected: selected] };
                if let Some(l) = thumb(&self.view()).and_then(|t| t.layer()) {
                    l.setBorderWidth(if selected { 2.0 } else { 0.0 });
                }
            })
        }

        /// Images belong to the LRU, not the cells (plan §9 "Reuse").
        #[unsafe(method(prepareForReuse))]
        fn prepare_for_reuse(&self) {
            guard(|| {
                // SAFETY: the superclass implements this method with this signature.
                let _: () = unsafe { msg_send![super(self), prepareForReuse] };
                if let Some(t) = thumb(&self.view()) {
                    set_image(&t, None);
                }
            })
        }
    }
);
