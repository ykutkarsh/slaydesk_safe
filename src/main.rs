use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::ptr::null_mut;
use std::time::Duration;

use windows::core::{w, IUnknown, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::Media::MediaFoundation::{
    IMFMediaSession, IMFMediaSource, IMFStreamDescriptor, IMFTopology, IMFVideoDisplayControl,
    MFCreateMediaSession, MFCreateSourceResolver, MFCreateTopology, MFCreateTopologyNode,
    MFCreateVideoRendererActivate, MFGetService, MFShutdown, MFStartup, MFSTARTUP_FULL,
    MF_RESOLUTION_MEDIASOURCE, MF_TOPOLOGY_OUTPUT_NODE, MF_TOPOLOGY_SOURCESTREAM_NODE,
    MF_TOPONODE_PRESENTATION_DESCRIPTOR, MF_TOPONODE_SOURCE, MF_TOPONODE_STREAMID,
    MF_TOPONODE_STREAM_DESCRIPTOR, MF_VERSION, MR_VIDEO_RENDER_SERVICE,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, EnumWindows, FindWindowExW, FindWindowW,
    GetClientRect, PeekMessageW, PostQuitMessage, RegisterClassW, SendMessageTimeoutW, SetParent,
    SetWindowPos, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, HWND_BOTTOM, MSG,
    PM_REMOVE, SMTO_NORMAL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_SHOW, WM_DESTROY,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

struct CliArgs {
    attach: bool,
    video_path: Option<String>,
}

fn log_line(msg: &str) {
    println!("{msg}");
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open("livewall.log")
    {
        let _ = writeln!(file, "{msg}");
    }
}

fn parse_args() -> CliArgs {
    let args: Vec<String> = env::args().collect();
    let mut attach = false;
    let mut video_path = None;
    let mut i = 1;

    while i < args.len() {
        match args[i].as_str() {
            "--attach" => {
                attach = true;
                i += 1;
            }
            "--video" if i + 1 < args.len() => {
                video_path = Some(args[i + 1].clone());
                i += 2;
            }
            arg if !arg.starts_with('-') && video_path.is_none() => {
                video_path = Some(arg.to_string());
                i += 1;
            }
            _ => i += 1,
        }
    }

    CliArgs { attach, video_path }
}

unsafe extern "system" fn enum_workerw_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if let Ok(shell) = FindWindowExW(hwnd, None, w!("SHELLDLL_DefView"), PCWSTR::null()) {
        if !shell.is_invalid() && !shell.0.is_null() {
            if let Ok(workerw) = FindWindowExW(None, hwnd, w!("WorkerW"), PCWSTR::null()) {
                if !workerw.is_invalid() && !workerw.0.is_null() {
                    let out = lparam.0 as *mut HWND;
                    *out = workerw;
                    return BOOL(0);
                }
            }
        }
    }
    BOOL(1)
}

unsafe fn find_workerw() -> Option<HWND> {
    let progman = FindWindowW(w!("Progman"), PCWSTR::null()).ok()?;
    if progman.is_invalid() || progman.0.is_null() {
        return None;
    }

    let mut result = 0usize;
    let _ = SendMessageTimeoutW(
        progman,
        0x052C,
        WPARAM(0),
        LPARAM(0),
        SMTO_NORMAL,
        1000,
        Some(&mut result),
    );

    let mut workerw = HWND(null_mut());
    let _ = EnumWindows(
        Some(enum_workerw_proc),
        LPARAM(&mut workerw as *mut HWND as isize),
    );

    if !workerw.is_invalid() && !workerw.0.is_null() {
        Some(workerw)
    } else {
        None
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn try_configure_evr(session: &IMFMediaSession, rect: &RECT) {
    let mut display_ptr: *mut std::ffi::c_void = null_mut();
    let hr = MFGetService(
        session,
        &MR_VIDEO_RENDER_SERVICE,
        &IMFVideoDisplayControl::IID,
        &mut display_ptr,
    );
    if hr.is_err() || display_ptr.is_null() {
        log_line("INFO: IMFVideoDisplayControl unavailable; continuing without EVR rect override");
        return;
    }

    let display = IMFVideoDisplayControl::from_raw(display_ptr);
    if let Err(err) = display.SetVideoPosition(null_mut(), rect) {
        log_line(&format!("INFO: SetVideoPosition skipped: {err:?}"));
    }
}

unsafe fn run_session(attach: bool, video_path: &str) -> Result<(), String> {
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| format!("MFStartup failed: {e:?}"))?;

    let outcome = (|| -> Result<(), String> {
        let class_name = w!("SlayDeskSafeWnd");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: HINSTANCE(null_mut()),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let ex_style = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(
            ex_style,
            class_name,
            w!("SlayDesk Safe"),
            WS_POPUP,
            0,
            0,
            1920,
            1080,
            None,
            None,
            None,
            None,
        )
        .map_err(|e| format!("CreateWindowExW failed: {e:?}"))?;

        if attach {
            match find_workerw() {
                Some(workerw) => {
                    let _ = SetParent(hwnd, workerw);
                    log_line("INFO: Attached to WorkerW");
                }
                None => log_line("INFO: WorkerW not found; running borderless non-activating window"),
            }
        }

        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        if GetMonitorInfoW(monitor, &mut mi).as_bool() {
            rect = mi.rcMonitor;
        }
        let _ = GetClientRect(hwnd, &mut rect);
        let _ = ShowWindow(hwnd, SW_SHOW);

        if attach {
            let _ = SetWindowPos(
                hwnd,
                HWND_BOTTOM,
                0,
                0,
                (rect.right - rect.left).max(1),
                (rect.bottom - rect.top).max(1),
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
        }

        let session: IMFMediaSession =
            MFCreateMediaSession(None).map_err(|e| format!("MFCreateMediaSession failed: {e:?}"))?;
        let resolver = MFCreateSourceResolver()
            .map_err(|e| format!("MFCreateSourceResolver failed: {e:?}"))?;

        let hpath = HSTRING::from(video_path);
        let mut obj_type = 0u32;
        let mut source_unk: Option<IUnknown> = None;

        let hr_resolve = resolver.CreateObjectFromURL(
            PCWSTR(hpath.as_ptr()),
            MF_RESOLUTION_MEDIASOURCE.0 as u32,
            None,
            &mut obj_type as *mut _ as *mut _,
            &mut source_unk,
        );
        if let Err(err) = hr_resolve {
            log_line(&format!("WARN: CreateObjectFromURL failed: {err:?}; keeping window alive"));
        }

        if let Some(unk) = source_unk {
            if let Ok(source) = unk.cast::<IMFMediaSource>() {
                if let Ok(pd) = source.CreatePresentationDescriptor() {
                    let count = pd.GetStreamDescriptorCount().unwrap_or(0);
                    if let Ok(topology) = MFCreateTopology() {
                        for idx in 0..count {
                            let mut selected = BOOL(0);
                            let mut sd: Option<IMFStreamDescriptor> = None;
                            if pd.GetStreamDescriptorByIndex(idx, &mut selected, &mut sd).is_err()
                                || !selected.as_bool()
                            {
                                continue;
                            }
                            let Some(sd) = sd else { continue };

                            let Ok(src_node) = MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE)
                            else {
                                continue;
                            };
                            let Ok(out_node) = MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE) else {
                                continue;
                            };
                            let Ok(activate) = MFCreateVideoRendererActivate(hwnd) else {
                                continue;
                            };

                            let _ = src_node.SetUnknown(&MF_TOPONODE_SOURCE, &source);
                            let _ = src_node.SetUnknown(&MF_TOPONODE_PRESENTATION_DESCRIPTOR, &pd);
                            let _ = src_node.SetUnknown(&MF_TOPONODE_STREAM_DESCRIPTOR, &sd);
                            let _ = out_node.SetObject(&activate);
                            let _ = out_node.SetUINT32(&MF_TOPONODE_STREAMID, 0);
                            let _ = topology.AddNode(&src_node);
                            let _ = topology.AddNode(&out_node);
                            let _ = src_node.ConnectOutput(0, &out_node, 0);
                        }
                        let _ = session.SetTopology(0, &topology);
                    }
                }
                try_configure_evr(&session, &rect);
                let _ = source.Shutdown();
            }
        }

        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == 0x0012 {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if msg.message == 0x0012 {
                break;
            }
            std::thread::sleep(Duration::from_millis(16));
        }

        let _ = session.Close();
        let _ = session.Shutdown();
        Ok(())
    })();

    let _ = MFShutdown();
    CoUninitialize();
    outcome
}

fn main() {
    let cli = parse_args();
    let Some(video_path) = cli.video_path else {
        eprintln!("Usage: slaydesk_safe [--attach] --video <video_path>");
        return;
    };

    if !Path::new(&video_path).exists() {
        eprintln!("Video file not found: {video_path}");
        return;
    }

    if let Err(err) = unsafe { run_session(cli.attach, &video_path) } {
        log_line(&format!("ERROR: {err}"));
    }
}
