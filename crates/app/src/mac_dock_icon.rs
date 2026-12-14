//! The Dock icon of a binary started outside its `.app` bundle, e.g. by `cargo run`.
//! macOS shows such a binary as a generic "exec" icon. The bundle from
//! `scripts/build-macos.sh` has its own `icon.icns` and is left alone.

use objc2::runtime::AnyObject;
use objc2::{class, msg_send};

/// The same picture `scripts/build-macos.sh` compiles into the bundle's `icon.icns`:
/// the 256px icon on a transparent 320px canvas, the margin macOS icons keep.
const ICON_PNG: &[u8] = include_bytes!("../assets/icon/teams-fast-macos.png");

/// Sets the Dock icon when the process has no bundle. Call it on the main thread
/// while the app runs.
pub(crate) fn install() {
    // SAFETY: main thread; `NSApp` exists while the app runs. The image is kept for the
    // life of the app, so it is never released.
    unsafe {
        let bundle: *mut AnyObject = msg_send![class!(NSBundle), mainBundle];
        let identifier: *mut AnyObject = msg_send![bundle, bundleIdentifier];
        if !identifier.is_null() {
            return;
        }
        let data: *mut AnyObject = msg_send![
            class!(NSData),
            dataWithBytes: ICON_PNG.as_ptr().cast::<std::ffi::c_void>(),
            length: ICON_PNG.len()
        ];
        let image: *mut AnyObject = msg_send![class!(NSImage), alloc];
        let image: *mut AnyObject = msg_send![image, initWithData: data];
        if image.is_null() {
            log::warn!("app icon not decoded: the Dock keeps the generic icon");
            return;
        }
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, setApplicationIconImage: image];
    }
}
