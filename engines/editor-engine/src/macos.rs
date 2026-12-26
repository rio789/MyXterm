//! Veto native termination (for example Dock > Quit) until the editor approves it.

use std::cell::{Cell, RefCell};

use gpui::AsyncApp;
use objc2::{
    ffi::class_addMethod,
    runtime::{AnyClass, AnyObject, Imp, Sel},
    sel,
};

thread_local! {
    static APP: RefCell<Option<AsyncApp>> = const { RefCell::new(None) };
    static APPROVED: Cell<bool> = const { Cell::new(false) };
}

pub fn install() -> bool {
    // The pinned GPUI macOS backend registers this class when constructing its
    // platform. Install before GPUI hands the delegate to NSApplication.
    let Some(class) = AnyClass::get(c"GPUIApplicationDelegate") else {
        return false;
    };
    // SAFETY: applicationShouldTerminate: is an NSApplicationDelegate method.
    // Its signature returns NSUInteger (the AppKit termination reply enum) and
    // takes the application object after self and _cmd. The runtime copies the
    // static type encoding, and rejects an existing implementation.
    unsafe {
        let implementation = std::mem::transmute::<
            extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize,
            Imp,
        >(should_terminate);
        class_addMethod(
            std::ptr::from_ref(class).cast_mut(),
            sel!(applicationShouldTerminate:),
            implementation,
            c"Q@:@".as_ptr(),
        )
        .as_bool()
    }
}

pub fn set_app(app: AsyncApp) {
    APP.with_borrow_mut(|slot| *slot = Some(app));
}

pub fn approve() {
    APPROVED.set(true);
}

pub(super) fn take_approval() -> bool {
    APPROVED.replace(false)
}

extern "C-unwind" fn should_terminate(_: *mut AnyObject, _: Sel, _: *mut AnyObject) -> usize {
    const CANCEL: usize = 0;
    const NOW: usize = 1;
    if take_approval() {
        return NOW;
    }
    let Some(app) = APP.with_borrow(Clone::clone) else {
        // No editor window or buffer exists during app setup.
        return NOW;
    };
    app.spawn(async |cx| cx.update(super::request_quit))
        .detach();
    CANCEL
}
