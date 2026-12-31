use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::time::Duration;

use windows::core::{w, HRESULT, IUnknown, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Foundation::GUID_NULL;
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
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, EnumWindows, FindWindowExW, FindWindowW,
    GetClientRect, PeekMessageW, PostQuitMessage, RegisterClassW, SendMessageTimeoutW, SetParent,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
    GWL_EXSTYLE, HWND_BOTTOM, MSG, PM_REMOVE, SMTO_NORMAL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SW_SHOW, WM_DESTROY, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    WS_POPUP, WS_VISIBLE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

struct CliArgs {
    attach: bool,
    video_path: Option<String>,
}

fn log_line(msg: &str) {
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| Path::new(".").to_path_buf());
    let log_path = exe_dir.join("livewall.log");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log_path) {
        let _ = writeln!(f, "{msg}");
    }
}

fn parse_args() -> CliArgs {
    let args: Vec<String> = env::args().collect();
    let mut attach = true;
    let mut video_path: Option<String> = None;
    let mut i = 1;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--attach" => {
                attach = true;
                i += 1;
            }
            "--no-attach" => {
                attach = false;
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
            log_line(&format!(
                "INFO: SHELLDLL_DefView {:?} found under parent {:?}",
                shell_dll.0, hwnd.0
            ));
            let workerw_ptr = lparam.0 as *mut HWND;
            match FindWindowExW(None, hwnd, w!("WorkerW"), PCWSTR::null()) {
                Ok(next_workerw) if !next_workerw.is_invalid() && !next_workerw.0.is_null() => {
                    log_line(&format!(
                        "INFO: Found sibling WorkerW {:?} after {:?}",
                        next_workerw.0, hwnd.0
                    ));
                    *workerw_ptr = next_workerw;
                    return BOOL(0);
                }
                Ok(_) => {
                    log_line(&format!(
                        "INFO: Sibling WorkerW after {:?} returned null handle",
                        hwnd.0
                    ));
                }
                Err(err) => {
                    log_line(&format!(
                        "INFO: No sibling WorkerW after {:?}: {err:?}",
                        hwnd.0
                    ));
                }
            }
        }
    }
    BOOL(1)
}

unsafe fn find_workerw() -> Option<HWND> {
    let progman = match FindWindowW(w!("Progman"), PCWSTR::null()) {
        Ok(hwnd) if !hwnd.is_invalid() && !hwnd.0.is_null() => {
            log_line(&format!("INFO: Progman found: {:?}", hwnd.0));
            hwnd
        }
        Ok(_) => {
            log_line("WARN: FindWindowW(Progman) returned null handle");
            return None;
        }
        Err(err) => {
            log_line(&format!("WARN: Progman not found: {err:?}"));
            return None;
        }
    };

    let res1 = SendMessageTimeoutW(
        progman,
        0x052C,
        WPARAM(0x0000_000D),
        LPARAM(1),
        SMTO_NORMAL,
        1000,
        None,
    );
    let res2 = SendMessageTimeoutW(
        progman,
        0x052C,
        WPARAM(0),
        LPARAM(0),
        SMTO_NORMAL,
        1000,
        None,
    );
    log_line(&format!(
        "INFO: Sent 0x052C to Progman {:?} (res1={}, res2={})",
        progman.0, res1.0, res2.0
    ));

    match FindWindowExW(progman, None, w!("SHELLDLL_DefView"), PCWSTR::null()) {
        Ok(defview) if !defview.is_invalid() && !defview.0.is_null() => {
            log_line(&format!(
                "INFO: SHELLDLL_DefView {:?} found directly under Progman {:?}",
                defview.0, progman.0
            ));
        }
        Ok(_) => {
            log_line("INFO: SHELLDLL_DefView under Progman returned null handle");
        }
        Err(err) => {
            log_line(&format!(
                "INFO: SHELLDLL_DefView not directly under Progman: {err:?}"
            ));
        }
    }

    let mut workerw = HWND::default();
    let _ = EnumWindows(
        Some(enum_windows_proc),
        LPARAM(&mut workerw as *mut HWND as isize),
    );
    if !workerw.is_invalid() && !workerw.0.is_null() {
        log_line(&format!(
            "INFO: Using sibling WorkerW from EnumWindows: {:?}",
            workerw.0
        ));
        return Some(workerw);
    }

    match FindWindowExW(progman, None, w!("WorkerW"), PCWSTR::null()) {
        Ok(progman_worker) if !progman_worker.is_invalid() && !progman_worker.0.is_null() => {
            log_line(&format!(
                "INFO: Using Progman child WorkerW: {:?}",
                progman_worker.0
            ));
            return Some(progman_worker);
        }
        Ok(_) => {
            log_line("INFO: Progman child WorkerW returned null handle");
        }
        Err(err) => {
            log_line(&format!(
                "INFO: No WorkerW child found under Progman: {err:?}"
            ));
        }
    }

    let mut fallback = HWND::default();
    let mut current = HWND::default();
    let mut count = 0usize;
    loop {
        match FindWindowExW(None, current, w!("WorkerW"), PCWSTR::null()) {
            Ok(w) if !w.is_invalid() && !w.0.is_null() => {
                count += 1;
                fallback = w;
                current = w;
            }
            _ => break,
        }
    }
    if !fallback.is_invalid() && !fallback.0.is_null() {
        log_line(&format!(
            "INFO: Using top-level fallback WorkerW {:?} (saw {count} WorkerW windows)",
            fallback.0
        ));
        return Some(fallback);
    }

    log_line("WARN: No WorkerW window found via EnumWindows, Progman, or top-level search");
    None
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn configure_display_control(session: &IMFMediaSession, rect: &RECT) {
    let mut ctrl: Option<IMFVideoDisplayControl> = None;
    for _ in 0..30 {
        let mut raw: *mut core::ffi::c_void = null_mut();
        if MFGetService(
            session,
            &MR_VIDEO_RENDER_SERVICE,
            &IMFVideoDisplayControl::IID,
            &mut raw,
        )
        .is_ok()
            && !raw.is_null()
        {
            ctrl = Some(IMFVideoDisplayControl::from_raw(raw));
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if let Some(display) = ctrl {
        let src = MFVideoNormalizedRect {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        };
        let _ = display.SetVideoPosition(Some(&src), Some(rect));
    }
}

unsafe fn build_topology(video_path: &str, hwnd: HWND) -> windows::core::Result<IMFTopology> {
    let resolver = MFCreateSourceResolver()?;
    let url = HSTRING::from(video_path);
    let mut obj_type = MF_OBJECT_INVALID;
    let mut unknown: Option<IUnknown> = None;
    resolver.CreateObjectFromURL(
        &url,
        MF_RESOLUTION_MEDIASOURCE.0 as u32,
        None,
        &mut obj_type,
        &mut unknown,
    )?;
    if obj_type == MF_OBJECT_INVALID {
        return Err(windows::core::Error::from(HRESULT(-1)));
    }
    let source: IMFMediaSource = unknown
        .ok_or_else(|| windows::core::Error::from(HRESULT(-1)))?
        .cast()?;

    let pd = source.CreatePresentationDescriptor()?;
    let stream_count = pd.GetStreamDescriptorCount()?;
    let topology = MFCreateTopology()?;

    for i in 0..stream_count {
        let mut selected = BOOL(0);
        let mut sd_opt: Option<IMFStreamDescriptor> = None;
        pd.GetStreamDescriptorByIndex(i, &mut selected, &mut sd_opt)?;
        if !selected.as_bool() {
            continue;
        }
        let sd = sd_opt.ok_or_else(|| windows::core::Error::from(HRESULT(-1)))?;
        let handler = sd.GetMediaTypeHandler()?;
        let major = handler.GetMajorType()?;

        let source_node = MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE)?;
        source_node.SetUnknown(&MF_TOPONODE_SOURCE, &source)?;
        source_node.SetUnknown(&MF_TOPONODE_PRESENTATION_DESCRIPTOR, &pd)?;
        source_node.SetUnknown(&MF_TOPONODE_STREAM_DESCRIPTOR, &sd)?;

        let output_node = MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE)?;
        let major_str = format!("{major:?}");
        if major_str.contains("73646976") || major_str.contains("Video") {
            let activate = MFCreateVideoRendererActivate(hwnd)?;
            output_node.SetObject(&activate)?;
        } else {
            let _ = output_node.SetUINT32(&MF_TOPONODE_STREAMID, 0);
            continue;
        }

        topology.AddNode(&source_node)?;
        topology.AddNode(&output_node)?;
        source_node.ConnectOutput(0, &output_node, 0)?;
    }

    Ok(topology)
}

unsafe fn run_session(video_path: &str, attach: bool) -> Result<(), String> {
    log_line(&format!(
        "INFO: Starting wallpaper video={video_path}, attach={attach}"
    ));

    let hmodule = GetModuleHandleW(PCWSTR::null()).map_err(|e| format!("GetModuleHandleW: {e:?}"))?;
    let hinstance = HINSTANCE(hmodule.0);
    let class_name = w!("SlayDeskLiveWallWindow");

    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wndproc),
        hInstance: hinstance,
        lpszClassName: class_name,
        ..Default::default()
    };
    let _ = RegisterClassW(&wc);

    let mut target_w = 1920;
    let mut target_h = 1080;
    let mut parent = HWND::default();

    if attach {
        if let Some(workerw) = find_workerw() {
            parent = workerw;
            let mut r = RECT::default();
            if GetClientRect(workerw, &mut r).is_ok() {
                target_w = (r.right - r.left).max(1);
                target_h = (r.bottom - r.top).max(1);
            }
            log_line(&format!("INFO: Attached target WorkerW ({target_w}x{target_h})"));
        } else {
            log_line("WARN: WorkerW not found, running unattached fallback");
        }
    }

    if parent.0.is_null() {
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let monitor = MonitorFromWindow(HWND::default(), MONITOR_DEFAULTTOPRIMARY);
        if GetMonitorInfoW(monitor, &mut mi).as_bool() {
            target_w = (mi.rcMonitor.right - mi.rcMonitor.left).max(1);
            target_h = (mi.rcMonitor.bottom - mi.rcMonitor.top).max(1);
        }
    }

    let ex_style = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
    let hwnd = CreateWindowExW(
        ex_style,
        class_name,
        w!("SlayDesk LiveWall"),
        WS_POPUP | WS_VISIBLE,
        0,
        0,
        target_w,
        target_h,
        None,
        None,
        hinstance,
        None,
    )
    .map_err(|e| format!("CreateWindowExW: {e:?}"))?;

    if !parent.0.is_null() {
        let _ = SetParent(hwnd, parent);
        let _ = SetWindowPos(
            hwnd,
            HWND_BOTTOM,
            0,
            0,
            target_w,
            target_h,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
    } else {
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style.0 as isize);
        let _ = SetWindowPos(
            hwnd,
            HWND_BOTTOM,
            0,
            0,
            target_w,
            target_h,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
    }
    let _ = ShowWindow(hwnd, SW_SHOW);

    let co_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    if co_hr.is_err() {
        return Err(format!("CoInitializeEx failed: {co_hr:?}"));
    }

    let mf_res = MFStartup(MF_VERSION, MFSTARTUP_FULL);
    if let Err(err) = mf_res {
        CoUninitialize();
        return Err(format!("MFStartup failed: {err:?}"));
    }

    let session = match MFCreateMediaSession(None) {
        Ok(s) => s,
        Err(err) => {
            let _ = MFShutdown();
            CoUninitialize();
            return Err(format!("MFCreateMediaSession failed: {err:?}"));
        }
    };

    let topology = match build_topology(video_path, hwnd) {
        Ok(t) => t,
        Err(err) => {
            let _ = session.Shutdown();
            let _ = MFShutdown();
            CoUninitialize();
            return Err(format!("build_topology failed: {err:?}"));
        }
    };

    if let Err(err) = session.SetTopology(0, &topology) {
        let _ = session.Shutdown();
        let _ = MFShutdown();
        CoUninitialize();
        return Err(format!("SetTopology failed: {err:?}"));
    }

    let mut rect = RECT::default();
    let _ = GetClientRect(hwnd, &mut rect);
    configure_display_control(&session, &rect);

    if let Err(err) = session.Start(&GUID_NULL, &PROPVARIANT::default()) {
        let _ = session.Shutdown();
        let _ = MFShutdown();
        CoUninitialize();
        return Err(format!("session.Start failed: {err:?}"));
    }

    log_line("INFO: MediaFoundation playback started");

    let mut msg = MSG::default();
    loop {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_DESTROY {
                let _ = session.Shutdown();
                let _ = MFShutdown();
                CoUninitialize();
                return Ok(());
            }
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }

        if let Ok(event) = session.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
            if let Ok(etype) = event.GetType() {
                if etype == MESessionEnded.0 as u32 {
                    let _ = session.Start(&GUID_NULL, &PROPVARIANT::default());
                }
            }
        }

        std::thread::sleep(Duration::from_millis(16));
    }
}

fn main() {
    let cli = parse_args();
    let Some(video_path) = cli.video_path else {
        log_line("ERROR: No video path provided");
        eprintln!("Usage: slaydesk_livewall.exe --video <path> [--attach | --no-attach]");
        std::process::exit(1);
    };

    if !Path::new(&video_path).exists() {
        log_line(&format!("ERROR: Video file does not exist: {video_path}"));
        eprintln!("Video file does not exist: {video_path}");
        std::process::exit(1);
    }

    let result = unsafe { run_session(&video_path, cli.attach) };
    if let Err(err) = result {
        log_line(&format!("ERROR: {err}"));
        eprintln!("{err}");
        std::process::exit(1);
    }
}
