//! System tray icon + global hotkey (raw Win32, hidden message window).
//!
//! Events arrive on a channel; the tray thread calls egui Context::request_repaint
//! so the UI wakes immediately even while idle.

use std::sync::mpsc::{channel, Receiver, Sender};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    /// Show/focus the main window.
    Show,
    /// Show the main window and open the New Download dialog.
    NewDownload,
    /// Exit the application.
    Quit,
}

pub struct Tray {
    pub events: Receiver<TrayEvent>,
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::sync::{Mutex, OnceLock};

    type Hwnd = isize;

    const WM_APP: u32 = 0x8000;
    const WM_TRAY: u32 = WM_APP + 1;
    const WM_COMMAND: u32 = 0x0111;
    const WM_HOTKEY: u32 = 0x0312;
    const WM_DESTROY: u32 = 0x0002;
    const WM_RBUTTONUP: u32 = 0x0205;
    const WM_LBUTTONDBLCLK: u32 = 0x0203;
    const WM_NULL: u32 = 0x0000;

    const NIM_ADD: u32 = 0;
    const NIM_DELETE: u32 = 2;
    const NIF_MESSAGE: u32 = 1;
    const NIF_ICON: u32 = 2;
    const NIF_TIP: u32 = 4;
    const MF_STRING: u32 = 0;
    const TPM_RIGHTBUTTON: u32 = 0x0002;
    const TPM_RETURNCMD: u32 = 0x0100;
    const MOD_ALT: u32 = 0x0001;
    const MOD_CONTROL: u32 = 0x0002;
    const MOD_NOREPEAT: u32 = 0x4000;
    const IDI_APPLICATION: usize = 32512;
    const SW_SHOW: i32 = 5;
    const SW_RESTORE: i32 = 9;

    pub static TX: OnceLock<Mutex<Option<Sender<TrayEvent>>>> = OnceLock::new();
    pub static CTX: OnceLock<egui::Context> = OnceLock::new();

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        wnd_proc: usize,
        cls_extra: i32,
        wnd_extra: i32,
        instance: isize,
        icon: isize,
        cursor: isize,
        background: isize,
        menu_name: *const u16,
        class_name: *const u16,
        icon_small: isize,
    }

    #[repr(C)]
    struct NotifyIconDataW {
        cb_size: u32,
        hwnd: Hwnd,
        uid: u32,
        flags: u32,
        callback_message: u32,
        icon: isize,
        tip: [u16; 128],
        state: u32,
        state_mask: u32,
        info: [u16; 256],
        version: u32,
        info_title: [u16; 64],
        info_flags: u32,
        guid_item: [u8; 16],
        balloon_icon: isize,
    }

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: Point,
        private: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(class: *const WndClassExW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: Hwnd,
            menu: isize,
            instance: isize,
            param: *mut std::ffi::c_void,
        ) -> Hwnd;
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn PostQuitMessage(exit_code: i32);
        fn DestroyWindow(hwnd: Hwnd) -> i32;
        fn RegisterHotKey(hwnd: Hwnd, id: i32, modifiers: u32, vk: u32) -> i32;
        fn UnregisterHotKey(hwnd: Hwnd, id: i32) -> i32;
        fn LoadIconW(instance: isize, icon: *const u16) -> isize;
        fn CreatePopupMenu() -> isize;
        fn AppendMenuW(menu: isize, flags: u32, id: usize, item: *const u16) -> i32;
        fn TrackPopupMenu(
            menu: isize,
            flags: u32,
            x: i32,
            y: i32,
            reserved: i32,
            hwnd: Hwnd,
            rect: *const std::ffi::c_void,
        ) -> i32;
        fn DestroyMenu(menu: isize) -> i32;
        fn GetCursorPos(point: *mut Point) -> i32;
        fn SetForegroundWindow(hwnd: Hwnd) -> i32;
        fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
        fn FindWindowW(class: *const u16, title: *const u16) -> Hwnd;
        fn PostMessageW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> isize;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn Shell_NotifyIconW(msg: u32, data: *const NotifyIconDataW) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn emit(event: TrayEvent) {
        if let Some(ctx) = CTX.get() {
            ctx.request_repaint();
        }
        if let Some(slot) = TX.get() {
            if let Ok(guard) = slot.lock() {
                if let Some(tx) = guard.as_ref() {
                    let _ = tx.send(event);
                }
            }
        }
    }

    unsafe fn show_main() {
        let title = wide("MyDLM");
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if hwnd != 0 {
            ShowWindow(hwnd, SW_RESTORE);
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
        }
    }

    unsafe fn show_menu(hwnd: Hwnd) {
        let menu = CreatePopupMenu();
        if menu == 0 {
            return;
        }
        AppendMenuW(menu, MF_STRING, 1, wide("Open MyDLM").as_ptr());
        AppendMenuW(menu, MF_STRING, 2, wide("New Download").as_ptr());
        AppendMenuW(menu, MF_STRING, 3, wide("Exit").as_ptr());
        let mut pt = Point { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        match cmd {
            1 => {
                show_main();
                emit(TrayEvent::Show);
            }
            2 => {
                show_main();
                emit(TrayEvent::NewDownload);
            }
            3 => emit(TrayEvent::Quit),
            _ => {}
        }
    }

    extern "system" fn wnd_proc(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize {
        unsafe {
            match msg {
                WM_TRAY => {
                    let ev = lparam as u32 & 0xFFFF;
                    if ev == WM_RBUTTONUP {
                        show_menu(hwnd);
                    } else if ev == WM_LBUTTONDBLCLK {
                        show_main();
                        emit(TrayEvent::Show);
                    }
                    0
                }
                WM_COMMAND => {
                    match wparam & 0xFFFF {
                        1 => {
                            show_main();
                            emit(TrayEvent::Show);
                        }
                        2 => {
                            show_main();
                            emit(TrayEvent::NewDownload);
                        }
                        3 => emit(TrayEvent::Quit),
                        _ => {}
                    }
                    0
                }
                WM_HOTKEY => {
                    show_main();
                    emit(TrayEvent::NewDownload);
                    0
                }
                WM_DESTROY => {
                    PostQuitMessage(0);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    pub fn run() {
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let class_name = wide("MyDLMTrayWindow");
            let wc = WndClassExW {
                cb_size: std::mem::size_of::<WndClassExW>() as u32,
                style: 0,
                wnd_proc: wnd_proc as *const () as usize,
                cls_extra: 0,
                wnd_extra: 0,
                instance,
                icon: LoadIconW(0, IDI_APPLICATION as *const u16),
                cursor: 0,
                background: 0,
                menu_name: std::ptr::null(),
                class_name: class_name.as_ptr(),
                icon_small: 0,
            };
            RegisterClassExW(&wc);
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                wide("MyDLM Tray").as_ptr(),
                0,
                0,
                0,
                0,
                0,
                -3, // HWND_MESSAGE
                0,
                instance,
                std::ptr::null_mut(),
            );
            if hwnd == 0 {
                return;
            }

            let mut nid: NotifyIconDataW = std::mem::zeroed();
            nid.cb_size = std::mem::size_of::<NotifyIconDataW>() as u32;
            nid.hwnd = hwnd;
            nid.uid = 1;
            nid.flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.callback_message = WM_TRAY;
            nid.icon = LoadIconW(0, IDI_APPLICATION as *const u16);
            for (i, u) in "MyDLM - Download Manager".encode_utf16().take(127).enumerate() {
                nid.tip[i] = u;
            }
            Shell_NotifyIconW(NIM_ADD, &nid);
            RegisterHotKey(hwnd, 1, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 'N' as u32);

            let mut msg: Msg = std::mem::zeroed();
            while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            Shell_NotifyIconW(NIM_DELETE, &nid);
            UnregisterHotKey(hwnd, 1);
            DestroyWindow(hwnd);
        }
    }
}

#[cfg(windows)]
pub fn start(ctx: egui::Context) -> Option<Tray> {
    let (tx, rx) = channel::<TrayEvent>();
    let _ = win::CTX.set(ctx);
    *win::TX.get_or_init(|| std::sync::Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(tx);
    let spawned = std::thread::Builder::new()
        .name("mydlm-tray".into())
        .spawn(win::run)
        .is_ok();
    if !spawned {
        return None;
    }
    Some(Tray { events: rx })
}

#[cfg(not(windows))]
pub fn start(_ctx: egui::Context) -> Option<Tray> {
    None
}
