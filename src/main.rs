use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::time::Duration;

use windows::core::{w, HRESULT, IUnknown, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::Media::MediaFoundation::{
    IMFMediaSession, IMFMediaSource, IMFStreamDescriptor, IMFTopology, IMFVideoDisplayControl,
    MESessionEnded, MFCreateMediaSession, MFCreateSourceResolver, MFCreateTopology,
    MFCreateTopologyNode, MFCreateVideoRendererActivate, MFGetService, MFShutdown, MFStartup,
    MFSTARTUP_FULL, MFVideoNormalizedRect, MF_EVENT_FLAG_NO_WAIT, MF_OBJECT_INVALID,
    MF_OBJECT_TYPE, MF_RESOLUTION_MEDIASOURCE, MF_TOPOLOGY_OUTPUT_NODE,
    MF_TOPOLOGY_SOURCESTREAM_NODE, MF_TOPONODE_PRESENTATION_DESCRIPTOR, MF_TOPONODE_SOURCE,
    MF_TOPONODE_STREAMID, MF_TOPONODE_STREAM_DESCRIPTOR, MF_VERSION, MR_VIDEO_RENDER_SERVICE,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, EnumWindows, FindWindowExW, FindWindowW,
    GetClientRect, PeekMessageW, PostQuitMessage, RegisterClassW, SendMessageTimeoutW, SetParent,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
    GWL_EXSTYLE, HWND_BOTTOM, MSG, PM_REMOVE, SMTO_NORMAL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SW_SHOW, WM_DESTROY, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    WS_POPUP,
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
    let mut video_path: Option<String> = None;
    let mut i = 1;

    while i < args.len() {
        match args[i].as_str() {
            "--attach" => {
                attach = true;
                i += 1;
            }
            "--video" => {
                if i + 1 < args.len() {
                    video_path = Some(args[i + 1].clone());
                    i += 2;
                } else {
                    log_line("ERROR: Missing value for --video");
                    return CliArgs {
                        attach,
                        video_path: None,
                    };
                }
            }
            arg if !arg.starts_with('-') && video_path.is_none() => {
                video_path = Some(arg.to_string());
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    CliArgs { attach, video_path }
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if let Ok(shell_dll) = FindWindowExW(hwnd, None, w!("SHELLDLL_DefView"), PCWSTR::null()) {
        if !shell_dll.is_invalid() && !shell_dll.0.is_null() {
            let workerw_ptr = lparam.0 as *mut HWND;
            if let Ok(next_workerw) = FindWindowExW(None, hwnd, w!("WorkerW"), PCWSTR::null()) {
                if !next_workerw.is_invalid() && !next_workerw.0.is_null() {
                    *workerw_ptr = next_workerw;
                }
            }
        }
    }
    BOOL(1)
}

unsafe fn find_workerw() -> Option<HWND> {
    let Ok(progman) = FindWindowW(w!("Progman"), PCWSTR::null()) else {
        return None;
    };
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
        Some(enum_windows_proc),
        LPARAM(&mut workerw as *mut HWND as isize),
    );

    if !workerw.is_invalid() && !workerw.0.is_null() {
        Some(workerw)
    } else {
        None
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn configure_display_control(session: &IMFMediaSession, rect: &RECT) {
    let mut display_ptr: *mut std::ffi::c_void = null_mut();
    let hr = MFGetService(
        session,
        &MR_VIDEO_RENDER_SERVICE,
        &IMFVideoDisplayControl::IID,
        &mut display_ptr,
    );

    if let Err(err) = hr {
        log_line(&format!(
            "WARN: MFGetService(IMFVideoDisplayControl) failed: {err:?}; continuing without EVR display control"
        ));
        return;
    }

    if display_ptr.is_null() {
        log_line("WARN: MFGetService returned null display pointer; skipping SetVideoPosition");
        return;
    }

    let display = IMFVideoDisplayControl::from_raw(display_ptr);
    let src_rect: *const MFVideoNormalizedRect = null();
    let dst_rect: *const RECT = std::ptr::from_ref(rect);
    if let Err(err) = display.SetVideoPosition(src_rect, dst_rect) {
        log_line(&format!("WARN: SetVideoPosition failed: {err:?}"));
    }
}

unsafe fn run_wallpaper(attach: bool, video_path: &str) -> Result<(), String> {
    let hr_com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    if hr_com.is_err() {
        log_line(&format!("WARN: CoInitializeEx returned {hr_com:?}"));
    }

    MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| format!("MFStartup failed: {e:?}"))?;

    let result = run_session(attach, video_path);

    if let Err(err) = MFShutdown() {
        log_line(&format!("WARN: MFShutdown failed: {err:?}"));
    }
    CoUninitialize();

    result
}

unsafe fn run_session(attach: bool, video_path: &str) -> Result<(), String> {
    let class_name = w!("SlayDeskSafeWindow");
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wndproc),
        hInstance: HINSTANCE(null_mut()),
        lpszClassName: class_name,
        ..Default::default()
    };
    let _ = RegisterClassW(&wc);

    let ex_style = if attach {
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT
    } else {
        WS_EX_TOOLWINDOW
    };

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
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style.0 as isize);
        match find_workerw() {
            Some(workerw) => {
                let _ = SetParent(hwnd, workerw);
                log_line("INFO: Attached window to WorkerW");
            }
            None => {
                log_line("WARN: WorkerW not found; running as standalone popup window");
            }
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
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
    }

    let session: IMFMediaSession =
        MFCreateMediaSession(None).map_err(|e| format!("MFCreateMediaSession failed: {e:?}"))?;
    let resolver =
        MFCreateSourceResolver().map_err(|e| format!("MFCreateSourceResolver failed: {e:?}"))?;

    let hpath = HSTRING::from(video_path);
    let mut obj_type: MF_OBJECT_TYPE = MF_OBJECT_INVALID;
    let mut source_unk: Option<IUnknown> = None;

    let vtbl = *(resolver.as_raw() as *const *const usize);
    let create_obj_from_url: unsafe extern "system" fn(
        *mut std::ffi::c_void,
        PCWSTR,
        u32,
        *mut std::ffi::c_void,
        *mut MF_OBJECT_TYPE,
        *mut Option<IUnknown>,
    ) -> HRESULT = std::mem::transmute(*vtbl.add(3));

    create_obj_from_url(
        resolver.as_raw(),
        PCWSTR(hpath.as_ptr()),
        MF_RESOLUTION_MEDIASOURCE.0 as u32,
        null_mut(),
        &mut obj_type,
        &mut source_unk,
    )
    .ok()
    .map_err(|e| format!("CreateObjectFromURL failed: {e:?}"))?;

    let source_unk = source_unk.ok_or_else(|| "Source resolver returned no object".to_string())?;
    let source: IMFMediaSource = source_unk
        .cast()
        .map_err(|e| format!("QueryInterface(IMFMediaSource) failed: {e:?}"))?;

    let pd = source
        .CreatePresentationDescriptor()
        .map_err(|e| format!("CreatePresentationDescriptor failed: {e:?}"))?;
    let stream_count = pd
        .GetStreamDescriptorCount()
        .map_err(|e| format!("GetStreamDescriptorCount failed: {e:?}"))?;

    let topology: IMFTopology =
        MFCreateTopology().map_err(|e| format!("MFCreateTopology failed: {e:?}"))?;

    let mut connected_streams = 0u32;
    for idx in 0..stream_count {
        let mut selected = BOOL(0);
        let mut sd_opt: Option<IMFStreamDescriptor> = None;
        if let Err(err) = pd.GetStreamDescriptorByIndex(idx, &mut selected, &mut sd_opt) {
            log_line(&format!(
                "WARN: GetStreamDescriptorByIndex({idx}) failed: {err:?}"
            ));
            continue;
        }
        let Some(sd) = sd_opt else {
            continue;
        };

        if !selected.as_bool() {
            continue;
        }

        let Ok(src_node) = MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE) else {
            log_line(&format!("WARN: Failed to create source node for stream {idx}"));
            continue;
        };
        if src_node.SetUnknown(&MF_TOPONODE_SOURCE, &source).is_err()
            || src_node
                .SetUnknown(&MF_TOPONODE_PRESENTATION_DESCRIPTOR, &pd)
                .is_err()
            || src_node
                .SetUnknown(&MF_TOPONODE_STREAM_DESCRIPTOR, &sd)
                .is_err()
            || topology.AddNode(&src_node).is_err()
        {
            log_line(&format!(
                "WARN: Failed to configure source node for stream {idx}"
            ));
            continue;
        }

        let Ok(out_node) = MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE) else {
            log_line(&format!("WARN: Failed to create output node for stream {idx}"));
            continue;
        };
        let Ok(activate) = MFCreateVideoRendererActivate(hwnd) else {
            log_line(&format!(
                "WARN: MFCreateVideoRendererActivate failed for stream {idx}"
            ));
            continue;
        };
        if out_node.SetObject(&activate).is_err()
            || out_node.SetUINT32(&MF_TOPONODE_STREAMID, 0).is_err()
            || topology.AddNode(&out_node).is_err()
            || src_node.ConnectOutput(0, &out_node, 0).is_err()
        {
            log_line(&format!(
                "WARN: Failed to connect output node for stream {idx}"
            ));
            continue;
        }

        connected_streams += 1;
    }

    if connected_streams == 0 {
        return Err("No media streams could be connected to the topology".to_string());
    }

    if let Err(err) = session.SetTopology(0, &topology) {
        log_line(&format!("WARN: SetTopology failed: {err:?}"));
    }

    configure_display_control(&session, &rect);

    if let Err(err) = session.Start(null(), null()) {
        log_line(&format!("WARN: session.Start failed: {err:?}"));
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

        if let Ok(event) = session.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
            if event.GetType().unwrap_or_default() == MESessionEnded.0 as u32 {
                let _ = session.Start(null(), null());
            }
        }

        std::thread::sleep(Duration::from_millis(16));
    }

    let _ = session.Close();
    let _ = session.Shutdown();
    let _ = source.Shutdown();
    log_line("Exited cleanly");
    Ok(())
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

    if let Err(err) = unsafe { run_wallpaper(cli.attach, &video_path) } {
        log_line(&format!("ERROR: {err}"));
        std::process::exit(1);
    }
}
