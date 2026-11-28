//! Utilities for interfacing with OS-specific APIs.

use objc2_core_graphics::CGError;

pub mod accessibility;
pub mod app;
pub mod axuielement;
pub mod carbon;
#[cfg(feature = "custom-event-loop")]
mod cocoa;

pub mod dispatch;
pub mod display_link;
pub mod enhanced_ui;
pub mod event;
pub mod event_tap;
pub mod executor;
pub mod geometry;
pub mod gesture;
pub mod haptics;
pub mod hotkey;
pub mod installed_apps;
pub mod mach;
pub mod observer;
pub mod power;
pub mod process;
pub mod run_loop;
pub mod screen;
pub mod service;
pub mod skylight;
pub mod space_switch;
pub mod timer;
pub mod window_notify;
pub mod window_recovery;
pub mod window_server;

/// The main thread's marker, for AppKit work that is skipped off the main thread. Under
/// `cfg(test)` a call off the main thread panics instead: the test runner runs tests in parallel,
/// off the main thread, and a test reaching AppKit there would pass by skipping the work.
pub fn main_thread() -> Option<objc2::MainThreadMarker> {
    let marker = objc2::MainThreadMarker::new();
    #[cfg(test)]
    assert!(
        marker.is_some(),
        "AppKit reached off the main thread in a test: it would pass by skipping the work"
    );
    marker
}

#[inline(always)]
pub fn cg_ok(err: CGError) -> Result<(), CGError> {
    if err == CGError::Success {
        Ok(())
    } else {
        Err(err)
    }
}

#[cfg(test)]
mod tests {
    /// A test that reaches AppKit off the main thread fails, not passes by skipping.
    #[test]
    fn appkit_off_the_main_thread_fails_a_test() {
        let off_main = std::thread::spawn(|| super::main_thread().is_some()).join();
        assert!(
            off_main.is_err(),
            "off the main thread, main_thread() panics under test"
        );
    }
}
