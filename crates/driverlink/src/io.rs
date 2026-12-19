//! User-mode driver IOCTL client + in-memory mock driver for tests.

use std::collections::VecDeque;

use crate::error::DriverError;
use crate::protocol::{
    DriverStats, FlowEvent, SubscribeRequest, DEVICE_PATH, DEVICE_PATH_TDI, FLOW_EVENT_SIZE,
    IOCTL_MYDLM_GET_STATS, IOCTL_MYDLM_READ_EVENT, IOCTL_MYDLM_REGISTER, IOCTL_MYDLM_UNREGISTER,
    STATS_SIZE, SUBSCRIBE_SIZE,
};

/// Thin IOCTL surface used by DriverClient and tests.
pub trait DriverIo {
    fn register_subscriber(&mut self, pid: u32) -> Result<(), DriverError>;
    fn unregister(&mut self) -> Result<(), DriverError>;
    /// Returns Ok(None) when the driver queue is empty.
    fn read_event(&mut self) -> Result<Option<FlowEvent>, DriverError>;
    fn stats(&mut self) -> Result<DriverStats, DriverError>;
}

/// Bounded in-memory mock of the driver device (capacity 256, like the kernel queue).
pub struct MemoryDriver {
    capacity: usize,
    queue: VecDeque<FlowEvent>,
    stats: DriverStats,
    pid_filter: Option<u32>,
    registered: bool,
}

pub const KERNEL_QUEUE_CAPACITY: usize = 256;

impl MemoryDriver {
    pub fn new() -> Self {
        Self {
            capacity: KERNEL_QUEUE_CAPACITY,
            queue: VecDeque::new(),
            stats: DriverStats {
                events_captured: 0,
                events_dropped: 0,
                queue_depth: 0,
                queue_capacity: KERNEL_QUEUE_CAPACITY as u32,
            },
            pid_filter: None,
            registered: false,
        }
    }

    /// Simulate the kernel callout pushing an event. Applies pid filter and
    /// bounded queue semantics (drop newest when full).
    pub fn push(&mut self, event: FlowEvent) -> bool {
        if let Some(pid) = self.pid_filter {
            if pid != 0 && event.pid != pid {
                return false;
            }
        }
        if !self.registered {
            return false;
        }
        self.stats.events_captured += 1;
        if self.queue.len() >= self.capacity {
            self.stats.events_dropped += 1;
            return false;
        }
        self.queue.push_back(event);
        self.stats.queue_depth = self.queue.len() as u32;
        true
    }

    pub fn pending(&self) -> usize {
        self.queue.len()
    }
}

impl Default for MemoryDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl DriverIo for MemoryDriver {
    fn register_subscriber(&mut self, pid: u32) -> Result<(), DriverError> {
        SubscribeRequest { pid }.to_wire();
        self.registered = true;
        self.pid_filter = if pid == 0 { None } else { Some(pid) };
        Ok(())
    }

    fn unregister(&mut self) -> Result<(), DriverError> {
        self.registered = false;
        self.pid_filter = None;
        Ok(())
    }

    fn read_event(&mut self) -> Result<Option<FlowEvent>, DriverError> {
        if !self.registered {
            return Err(DriverError::Protocol("not subscribed".into()));
        }
        let ev = self.queue.pop_front();
        self.stats.queue_depth = self.queue.len() as u32;
        Ok(ev)
    }

    fn stats(&mut self) -> Result<DriverStats, DriverError> {
        Ok(self.stats)
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *const u8,
            disposition: u32,
            flags: u32,
            template: isize,
        ) -> isize;
        fn DeviceIoControl(
            device: isize,
            code: u32,
            in_buf: *const u8,
            in_len: u32,
            out_buf: *mut u8,
            out_len: u32,
            returned: *mut u32,
            overlapped: *mut u8,
        ) -> i32;
        fn CloseHandle(handle: isize) -> i32;
        fn GetLastError() -> u32;
    }

    const INVALID_HANDLE_VALUE: isize = -1;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    pub(super) const ERROR_NO_MORE_ITEMS: u32 = 259;
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_PATH_NOT_FOUND: u32 = 3;

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    /// Owned Win32 device handle for \\.\MyDlmSniff (or fallback TDI device).
    pub struct DeviceHandle {
        handle: isize,
        path: String,
    }

    impl DeviceHandle {
        pub fn open_default() -> Result<Self, DriverError> {
            match Self::open_path(DEVICE_PATH) {
                Ok(h) => Ok(h),
                Err(_) => Self::open_path(DEVICE_PATH_TDI),
            }
        }

        pub fn open_path(path: &str) -> Result<Self, DriverError> {
            let w = wide(path);
            let h = unsafe {
                CreateFileW(
                    w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    0,
                )
            };
            if h == INVALID_HANDLE_VALUE {
                let code = unsafe { GetLastError() };
                let op = if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
                    "CreateFileW(device not loaded)"
                } else {
                    "CreateFileW"
                };
                return Err(DriverError::Win32 { code, op });
            }
            Ok(Self { handle: h, path: path.to_string() })
        }

        pub fn path(&self) -> &str {
            &self.path
        }

        pub(super) fn ioctl(&self, code: u32, input: &[u8], output: &mut [u8]) -> Result<usize, DriverError> {
            let mut returned: u32 = 0;
            let ok = unsafe {
                DeviceIoControl(
                    self.handle,
                    code,
                    if input.is_empty() { std::ptr::null() } else { input.as_ptr() },
                    input.len() as u32,
                    output.as_mut_ptr(),
                    output.len() as u32,
                    &mut returned,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                return Err(DriverError::Win32 { code: err, op: "DeviceIoControl" });
            }
            Ok(returned as usize)
        }
    }

    impl Drop for DeviceHandle {
        fn drop(&mut self) {
            if self.handle != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.handle);
                }
            }
        }
    }

    /// Live probe: is the driver device loaded and openable?
    pub fn probe_driver() -> Result<String, DriverError> {
        let h = DeviceHandle::open_default()?;
        let mut out = [0u8; STATS_SIZE];
        h.ioctl(IOCTL_MYDLM_GET_STATS, &[], &mut out)?;
        let stats = DriverStats::from_wire(&out[..])?;
        Ok(format!("{} depth {}/{}", h.path(), stats.queue_depth, stats.queue_capacity))
    }

    pub use super::io_helpers::{build_register, parse_stats, parse_event_opt};
}

#[cfg(windows)]
mod io_helpers {
    use super::*;

    pub fn build_register(pid: u32) -> [u8; SUBSCRIBE_SIZE] {
        SubscribeRequest { pid }.to_wire()
    }

    pub fn parse_stats(out: &[u8]) -> Result<DriverStats, DriverError> {
        DriverStats::from_wire(out)
    }

    pub fn parse_event_opt(out: &[u8]) -> Result<FlowEvent, DriverError> {
        if out.len() < FLOW_EVENT_SIZE {
            return Err(DriverError::Protocol("short event response".into()));
        }
        FlowEvent::from_wire(&out[..FLOW_EVENT_SIZE])
    }
}

/// Blocking IOCTL client for the loaded driver device.
#[cfg(windows)]
pub struct DriverClient {
    handle: win::DeviceHandle,
    subscribed: bool,
}

#[cfg(windows)]
impl DriverClient {
    pub fn open_default() -> Result<Self, DriverError> {
        Ok(Self { handle: win::DeviceHandle::open_default()?, subscribed: false })
    }

    pub fn open_path(path: &str) -> Result<Self, DriverError> {
        Ok(Self { handle: win::DeviceHandle::open_path(path)?, subscribed: false })
    }

    pub fn path(&self) -> &str {
        self.handle.path()
    }
}

#[cfg(windows)]
impl DriverIo for DriverClient {
    fn register_subscriber(&mut self, pid: u32) -> Result<(), DriverError> {
        let input = win::build_register(pid);
        self.handle.ioctl(IOCTL_MYDLM_REGISTER, &input, &mut [])?;
        self.subscribed = true;
        Ok(())
    }

    fn unregister(&mut self) -> Result<(), DriverError> {
        self.handle.ioctl(IOCTL_MYDLM_UNREGISTER, &[], &mut [])?;
        self.subscribed = false;
        Ok(())
    }

    fn read_event(&mut self) -> Result<Option<FlowEvent>, DriverError> {
        if !self.subscribed {
            return Err(DriverError::Protocol("not subscribed".into()));
        }
        let mut out = [0u8; FLOW_EVENT_SIZE];
        match self.handle.ioctl(IOCTL_MYDLM_READ_EVENT, &[], &mut out) {
            Ok(n) if n >= FLOW_EVENT_SIZE => Ok(Some(win::parse_event_opt(&out[..n])?)),
            Ok(_) => Err(DriverError::Protocol("short event response".into())),
            Err(DriverError::Win32 { code, .. }) if code == win::ERROR_NO_MORE_ITEMS => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn stats(&mut self) -> Result<DriverStats, DriverError> {
        let mut out = [0u8; STATS_SIZE];
        let n = self.handle.ioctl(IOCTL_MYDLM_GET_STATS, &[], &mut out)?;
        win::parse_stats(&out[..n.min(STATS_SIZE)])
    }
}

#[cfg(windows)]
impl Drop for DriverClient {
    fn drop(&mut self) {
        if self.subscribed {
            let _ = self.unregister();
        }
    }
}

#[cfg(windows)]
pub use win::probe_driver;
