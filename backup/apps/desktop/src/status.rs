//! The macOS menu bar item (ABOUT.md platform features): the number of
//! cards due today, with a menu to open Inza or quit. GPUI has no status
//! item API, so this talks to AppKit directly through objc2. Other
//! platforms: nothing yet.

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject};
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSApplication, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
        NSVariableStatusItemLength,
    };
    use objc2_foundation::NSString;

    define_class!(
        // SAFETY: NSObject has no subclassing requirements, and the class
        // has no instance variables.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "InzaStatusTarget"]
        struct Target;

        impl Target {
            #[unsafe(method(open:))]
            fn open(&self, _sender: Option<&AnyObject>) {
                let mtm = MainThreadMarker::from(self);
                let app = NSApplication::sharedApplication(mtm);
                #[allow(deprecated)]
                app.activateIgnoringOtherApps(true);
                for w in app.windows().iter() {
                    if w.isMiniaturized() {
                        w.deminiaturize(None);
                    }
                    w.makeKeyAndOrderFront(None);
                }
            }
        }
    );

    struct Item {
        item: Retained<NSStatusItem>,
        due: Retained<NSMenuItem>,
        _target: Retained<Target>,
    }

    thread_local! {
        static ITEM: RefCell<Option<Item>> = const { RefCell::new(None) };
    }

    fn create(mtm: MainThreadMarker) -> Item {
        let bar = NSStatusBar::systemStatusBar();
        let item = bar.statusItemWithLength(NSVariableStatusItemLength);
        let target: Retained<Target> = unsafe { msg_send![Target::alloc(mtm), init] };
        let menu = NSMenu::new(mtm);
        let entry = |title: &str, action: Option<objc2::runtime::Sel>, key: &str| unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                action,
                &NSString::from_str(key),
            )
        };
        let due = entry("", None, "");
        due.setEnabled(false);
        menu.addItem(&due);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let open = entry("Open Inza", Some(sel!(open:)), "");
        unsafe { open.setTarget(Some(&target)) };
        menu.addItem(&open);
        let quit = entry("Quit Inza", Some(sel!(terminate:)), "q");
        menu.addItem(&quit);
        item.setMenu(Some(&menu));
        if let Some(button) = item.button(mtm) {
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("rectangle.stack"),
                Some(&NSString::from_str("Inza")),
            ) {
                img.setTemplate(true);
                button.setImage(Some(&img));
            }
            button.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeft);
        }
        Item {
            item,
            due,
            _target: target,
        }
    }

    pub fn set_due(n: u32) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        ITEM.with(|cell| {
            let mut cell = cell.borrow_mut();
            let it = cell.get_or_insert_with(|| create(mtm));
            let (title, line) = super::texts(n);
            if let Some(button) = it.item.button(mtm) {
                button.setTitle(&NSString::from_str(&title));
            }
            it.due.setTitle(&NSString::from_str(&line));
        });
    }
}

/// The item's title beside its icon, and the first line of its menu.
#[cfg(any(target_os = "macos", test))]
fn texts(due: u32) -> (String, String) {
    if due == 0 {
        return (String::new(), "Nothing due today".into());
    }
    (
        format!(" {}", crate::format::number(due)),
        format!("{} due today", crate::format::plural(due as usize, "card")),
    )
}

#[cfg(target_os = "macos")]
pub use imp::set_due;

#[cfg(not(target_os = "macos"))]
pub fn set_due(_n: u32) {}

#[cfg(test)]
mod tests {
    #[test]
    fn the_due_count_reads_with_separators() {
        assert_eq!(super::texts(0), (String::new(), "Nothing due today".into()));
        assert_eq!(super::texts(1).1, "1 card due today");
        assert_eq!(
            super::texts(1234),
            (" 1,234".into(), "1,234 cards due today".into())
        );
    }
}
