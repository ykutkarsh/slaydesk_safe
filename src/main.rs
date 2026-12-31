use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::ptr::null_mut;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GetMonitorInfoW,
    MonitorFromWindow, UpdateWindow, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, EnumWindows, FindWindowExW, FindWindowW,
    GetMessageW, PostQuitMessage, RegisterClassW, SendMessageTimeoutW, SetParent, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, MSG, SMTO_NORMAL, SW_SHOW, WM_DESTROY, WM_PAINT,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};

fn log_line(msg: &str) {
    println!("{msg}");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open("livewall.log") {
        let _ = writeln!(f, "{msg}");
    }
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let shell = FindWindowExW(hwnd, HWND(null_mut()), w!("SHELLDLL_DefView"), PCWSTR::null())
        .unwrap_or(HWND(null_mut()));
    if !shell.0.is_null() {
        let worker = FindWindowExW(HWND(null_mut()), hwnd, w!("WorkerW"), PCWSTR::null())
            .unwrap_or(HWND(null_mut()));
        if !worker.0.is_null() {
            *(lparam.0 as *mut isize) = worker.0 as isize;
            return BOOL(0);
        }
    }
    BOOL(1)
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            // COLORREF is 0x00BBGGRR -> dark blue RGB(10, 35, 90)
            let brush = CreateSolidBrush(COLORREF(0x005A_230A));
            FillRect(hdc, &ps.rcPaint, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let attach = args.iter().any(|a| a == "--attach");
    log_line(&format!("Starting slaydesk_safe (attach={attach})"));

    unsafe {
        let class_name = w!("SlaydeskSafeWnd");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: HINSTANCE(null_mut()),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mon = MonitorFromWindow(HWND(null_mut()), MONITOR_DEFAULTTOPRIMARY);
        let _ = GetMonitorInfoW(mon, &mut info);
        let w = info.rcMonitor.right - info.rcMonitor.left;
        let h = info.rcMonitor.bottom - info.rcMonitor.top;

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name,
            w!("SlaydeskSafe"),
            WS_POPUP,
            info.rcMonitor.left,
            info.rcMonitor.top,
            w,
            h,
            HWND(null_mut()),
            None,
            None,
            None,
        )
        .unwrap_or(HWND(null_mut()));

        if hwnd.0.is_null() {
            log_line("ERROR: CreateWindowExW returned null");
            return;
        }
        log_line(&format!("Created window HWND={:?} ({w}x{h})", hwnd.0));

        if attach {
            let progman = FindWindowW(w!("Progman"), PCWSTR::null()).unwrap_or(HWND(null_mut()));
            if progman.0.is_null() {
                log_line("WARN: Progman not found");
            } else {
                let mut res: usize = 0;
                let _ = SendMessageTimeoutW(
                    progman,
                    0x052C,
                    WPARAM(0),
                    LPARAM(0),
                    SMTO_NORMAL,
                    1000,
                    Some(&mut res),
                );
                let mut worker_raw: isize = 0;
                let _ = EnumWindows(
                    Some(enum_windows_proc),
                    LPARAM(&mut worker_raw as *mut isize as isize),
                );
                let target = if worker_raw != 0 {
                    log_line(&format!("Found WorkerW={:x}", worker_raw));
                    HWND(worker_raw as *mut _)
                } else {
                    log_line("Fallback to Progman");
                    progman
                };
                let prev = SetParent(hwnd, target);
                log_line(&format!("SetParent returned {:?}", prev));
            }
        }

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND(null_mut()), 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        log_line("Exited cleanly");
    }
}
