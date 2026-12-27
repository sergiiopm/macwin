//! Clock of frames in step with the screen.
//!
//! A separate thread waits for each refresh of the monitor (`DwmFlush`) and tells the
//! window with a message. That way it draws exactly once per frame, at the real pace
//! of the monitor (60, 144, 165 Hz…), instead of with the timers of Windows, which go
//! in steps of about 15 ms and stutter. If there is nothing to animate, the thread
//! sleeps and costs nothing.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

struct Shared {
    active: AtomicBool,
    /// There is already a message in the queue, and no more are sent until it is handled.
    posted: AtomicBool,
    quit: AtomicBool,
    hwnd: AtomicIsize,
    msg: u32,
    lock: Mutex<()>,
    wake: Condvar,
}

pub struct FrameClock {
    shared: Arc<Shared>,
}

impl FrameClock {
    pub fn new(hwnd: HWND, msg: u32) -> Self {
        let shared = Arc::new(Shared {
            active: AtomicBool::new(false),
            posted: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            hwnd: AtomicIsize::new(hwnd.0 as isize),
            msg,
            lock: Mutex::new(()),
            wake: Condvar::new(),
        });
        let s = shared.clone();
        std::thread::spawn(move || {
            loop {
                if s.quit.load(Ordering::Acquire) {
                    break;
                }
                if !s.active.load(Ordering::Acquire) {
                    let guard = s.lock.lock().unwrap();
                    let _guard = s
                        .wake
                        .wait_while(guard, |_| {
                            !s.active.load(Ordering::Acquire) && !s.quit.load(Ordering::Acquire)
                        })
                        .unwrap();
                    continue;
                }
                if unsafe { DwmFlush() }.is_err() {
                    std::thread::sleep(Duration::from_millis(8));
                }
                if s.active.load(Ordering::Acquire) && !s.posted.swap(true, Ordering::AcqRel) {
                    let hwnd = HWND(s.hwnd.load(Ordering::Relaxed) as *mut _);
                    unsafe {
                        let _ = PostMessageW(Some(hwnd), s.msg, WPARAM(0), LPARAM(0));
                    }
                }
            }
        });
        Self { shared }
    }

    /// Asks for frames until `stop` is called.
    pub fn start(&self) {
        if !self.shared.active.swap(true, Ordering::AcqRel) {
            let _guard = self.shared.lock.lock().unwrap();
            self.shared.wake.notify_one();
        }
    }

    pub fn stop(&self) {
        self.shared.active.store(false, Ordering::Release);
    }

    /// The frame has been handled, and the next message can be sent.
    pub fn handled(&self) {
        self.shared.posted.store(false, Ordering::Release);
    }
}

impl Drop for FrameClock {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Release);
        let _guard = self.shared.lock.lock().unwrap();
        self.shared.wake.notify_one();
    }
}
