//! One Glassway (main window and tray icon) per Windows session: starting it
//! again asks the running one to show its window (or to start call audio).

#[derive(Clone, Copy, Debug)]
pub enum Request {
    Show,
    CallAudio,
}

#[cfg(windows)]
mod imp {
    use super::Request;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        CreateEventW, OpenEventW, SetEvent, WaitForMultipleObjects, EVENT_MODIFY_STATE, INFINITE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};

    const SHOW: &str = "Local\\Glassway.Show";
    const CALL_AUDIO: &str = "Local\\Glassway.CallAudio";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn create_event(name: &str) -> HANDLE {
        let name = wide(name);
        // Auto-reset, not signaled
        unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) }
    }

    pub struct Instance {
        // Handles stored as integers so that the listening thread can use them
        events: [usize; 2],
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    /// Becomes the running instance, or returns None if one already runs
    pub fn acquire() -> Option<Instance> {
        let show = create_event(SHOW);
        if show.is_null() {
            return None;
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe { CloseHandle(show) };
            return None;
        }
        let call = create_event(CALL_AUDIO);
        Some(Instance {
            events: [show as usize, call as usize],
            stop: Arc::new(AtomicBool::new(false)),
            thread: None,
        })
    }

    impl Instance {
        /// Calls `on_request` (on another thread) for each request
        pub fn listen(&mut self, on_request: impl Fn(Request) + Send + 'static) {
            let events = self.events;
            let stop = self.stop.clone();
            self.thread = Some(std::thread::spawn(move || loop {
                let handles = [events[0] as HANDLE, events[1] as HANDLE];
                let ret = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                match ret.wrapping_sub(WAIT_OBJECT_0) {
                    0 => on_request(Request::Show),
                    1 => on_request(Request::CallAudio),
                    _ => break,
                }
            }));
        }
    }

    impl Drop for Instance {
        /// Lets another instance start (used before restarting after install)
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            unsafe { SetEvent(self.events[0] as HANDLE) };
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            for event in self.events {
                if event != 0 {
                    unsafe { CloseHandle(event as HANDLE) };
                }
            }
        }
    }

    /// Sends a request to the running instance
    pub fn send(request: Request) -> bool {
        let name = wide(match request {
            Request::Show => SHOW,
            Request::CallAudio => CALL_AUDIO,
        });
        unsafe {
            // Let it bring its window to the front
            AllowSetForegroundWindow(ASFW_ANY);
            let event = OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr());
            if event.is_null() {
                return false;
            }
            let ok = SetEvent(event) != 0;
            CloseHandle(event);
            ok
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Request;

    pub struct Instance;

    pub fn acquire() -> Option<Instance> {
        Some(Instance)
    }

    impl Instance {
        pub fn listen(&mut self, _on_request: impl Fn(Request) + Send + 'static) {}
    }

    pub fn send(_request: Request) -> bool {
        false
    }
}

pub use imp::{acquire, send};
