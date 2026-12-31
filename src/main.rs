use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::ptr::null_mut;
use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::Media::MediaFoundation::{
    IMFMediaSession, IMFMediaSource, IMFTopology, IMFVideoDisplayControl,
    MFCreateMediaSession, MFCreateSourceResolver, MFCreateTopology, MFCreateTopologyNode,
    MFCreateVideoRendererActivate, MFGetService, MFShutdown, MFStartup,
    MF_E_END_OF_PRESENTATION, MF_RESOLUTION_MEDIASOURCE, MF_TOPOLOGY_OUTPUT_NODE,
    MF_TOPOLOGY_SOURCESTREAM_NODE, MF_TOPONODE_STREAM_ID, MF_TOPONODE_SOURCE,
    MF_TOPONODE_PRESENTATION_DESCRIPTOR, MF_VERSION, MF_VIDEO_RENDERER_DEFAULT_SERVICE,
    MF_ACTIVATE_OBJECT_UNKNOWN, MF_MEDIA_SESSION_EVENT_MEDIA_ENDED, MF_STARTUP_FULL,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, EnumWindows, FindWindowExW, FindWindowW,
    GetClientRect, GetMessageW, PostQuitMessage, RegisterClassW, SendMessageTimeoutW, SetParent,
    ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, MSG, SMTO_NORMAL, SW_SHOW, WM_DESTROY,
    WM_SIZE, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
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
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn find_video_arg(args: &[String]) -> Option<String> {
    if let Some(pos) = args.iter().position(|a| a == "--video") {
        return args.get(pos + 1).cloned();
    }
    None
}

unsafe fn build_video_session(hwnd: HWND, video_path: &str) -> windows::core::Result<(IMFMediaSession, IMFMediaSource, IMFVideoDisplayControl)> {
    let session = MFCreateMediaSession(None)?;
    let resolver = MFCreateSourceResolver()?;
    let hpath = HSTRING::from(video_path);

    let mut obj_type = Default::default();
    let source_unk = resolver.CreateObjectFromURL(&hpath, MF_RESOLUTION_MEDIASOURCE.0 as u32, None, &mut obj_type)?;
    let source: IMFMediaSource = source_unk.cast()?;

    let pd = source.CreatePresentationDescriptor()?;
    let stream_count = pd.GetStreamDescriptorCount()?;
    let topology: IMFTopology = MFCreateTopology()?;

    let mut evr_activate = None;
    for i in 0..stream_count {
        let mut selected = BOOL(0);
        let sd = pd.GetStreamDescriptorByIndex(i, &mut selected)?;
        if !selected.as_bool() {
            continue;
        }
        let handler = sd.GetMediaTypeHandler()?;
        let major = handler.GetMajorType()?;
        // Only wire up the video stream (keeps wallpaper automatically muted)
        if major != windows::Win32::Media::MediaFoundation::MFMediaType_Video {
            continue;
        }

        let src_node = MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE)?;
        src_node.SetUnknown(&MF_TOPONODE_SOURCE, &source)?;
        src_node.SetUnknown(&MF_TOPONODE_PRESENTATION_DESCRIPTOR, &pd)?;
        src_node.SetUnknown(&windows::Win32::Media::MediaFoundation::MF_TOPONODE_STREAM_DESCRIPTOR, &sd)?;
        topology.AddNode(&src_node)?;

        let activate = MFCreateVideoRendererActivate(hwnd)?;
        let out_node = MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE)?;
        out_node.SetObject(&activate)?;
        out_node.SetUINT32(&MF_TOPONODE_STREAM_ID, 0)?;
        topology.AddNode(&out_node)?;

        src_node.ConnectOutput(0, &out_node, 0)?;
        evr_activate = Some(activate);
        break;
    }

    session.SetTopology(0, &topology)?;

    let mut display: Option<IMFVideoDisplayControl> = None;
    if let Some(_act) = evr_activate {
        // Retrieve video display control once session resolves the topology
        let mut rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut rect);
        if let Ok(ctrl) = MFGetService::<IMFVideoDisplayControl>(&session, &MF_VIDEO_RENDERER_DEFAULT_SERVICE) {
            let _ = ctrl.SetVideoWindow(hwnd);
            let _ = ctrl.SetVideoPosition(None, &rect);
            display = Some(ctrl);
        }
    }

    Ok((session, source, display.unwrap_or_else(|| panic!("No video display control"))))
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let attach = args.iter().any(|a| a == "--attach");
    let video_path = find_video_arg(&args);

    log_line(&format!("Starting slaydesk_safe (attach={attach}, video={:?})", video_path));

    let Some(path) = video_path else {
        log_line("ERROR: Provide a video with --video \"C:\\path\\to\\wallpaper.mp4\"");
        return;
    };
    if !Path::new(&path).exists() {
        log_line(&format!("ERROR: File not found: {path}"));
        return;
    }

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = MFStartup(MF_VERSION, MF_STARTUP_FULL);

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
            if !progman.0.is_null() {
                let mut res: usize = 0;
                let _ = SendMessageTimeoutW(progman, 0x052C, WPARAM(0), LPARAM(0), SMTO_NORMAL, 1000, Some(&mut res));
                let mut worker_raw: isize = 0;
                let _ = EnumWindows(Some(enum_windows_proc), LPARAM(&mut worker_raw as *mut isize as isize));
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

        let session = match MFCreateMediaSession(None) {
            Ok(s) => s,
            Err(e) => {
                log_line(&format!("ERROR: MFCreateMediaSession failed: {e:?}"));
                return;
            }
        };

        let resolver = match MFCreateSourceResolver() {
            Ok(r) => r,
            Err(e) => {
                log_line(&format!("ERROR: MFCreateSourceResolver failed: {e:?}"));
                return;
            }
        };

        let mut obj_type = Default::default();
        let source_unk = match resolver.CreateObjectFromURL(&HSTRING::from(&path), MF_RESOLUTION_MEDIASOURCE.0 as u32, None, &mut obj_type) {
            Ok(u) => u,
            Err(e) => {
                log_line(&format!("ERROR: Could not open video URL: {e:?}"));
                return;
            }
        };
        let source: IMFMediaSource = source_unk.cast().unwrap();
        let pd = source.CreatePresentationDescriptor().unwrap();
        let topology = MFCreateTopology().unwrap();

        let stream_count = pd.GetStreamDescriptorCount().unwrap_or(0);
        for i in 0..stream_count {
            let mut selected = BOOL(0);
            if let Ok(sd) = pd.GetStreamDescriptorByIndex(i, &mut selected) {
                if !selected.as_bool() { continue; }
                if let Ok(handler) = sd.GetMediaTypeHandler() {
                    if let Ok(major) = handler.GetMajorType() {
                        if major == windows::Win32::Media::MediaFoundation::MFMediaType_Video {
                            let src_node = MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE).unwrap();
                            let _ = src_node.SetUnknown(&MF_TOPONODE_SOURCE, &source);
                            let _ = src_node.SetUnknown(&MF_TOPONODE_PRESENTATION_DESCRIPTOR, &pd);
                            let _ = src_node.SetUnknown(&windows::Win32::Media::MediaFoundation::MF_TOPONODE_STREAM_DESCRIPTOR, &sd);
                            let _ = topology.AddNode(&src_node);

                            let activate = MFCreateVideoRendererActivate(hwnd).unwrap();
                            let out_node = MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE).unwrap();
                            let _ = out_node.SetObject(&activate);
                            let _ = out_node.SetUINT32(&MF_TOPONODE_STREAM_ID, 0);
                            let _ = topology.AddNode(&out_node);

                            let _ = src_node.ConnectOutput(0, &out_node, 0);
                            break;
                        }
                    }
                }
            }
        }

        let _ = session.SetTopology(0, &topology);
        let start_var = Default::default();
        let _ = session.Start(&windows::core::GUID::zeroed(), &start_var);
        log_line("Playback started (looping muted video)");

        let mut msg = MSG::default();
        loop {
            if let Ok(event) = session.GetEvent(0) {
                if let Ok(ev_type) = event.GetType() {
                    if ev_type == MF_MEDIA_SESSION_EVENT_MEDIA_ENDED.0 as u32 {
                        let _ = session.Start(&windows::core::GUID::zeroed(), &start_var);
                    }
                }
            }
            while windows::Win32::UI::WindowsAndMessaging::PeekMessageW(
                &mut msg,
                HWND(null_mut()),
                0,
                0,
                windows::Win32::UI::WindowsAndMessaging::PM_REMOVE,
            )
            .into()
            {
                if msg.message == windows::Win32::UI::WindowsAndMessaging::WM_QUIT {
                    let _ = session.Close();
                    let _ = source.Shutdown();
                    let _ = MFShutdown();
                    CoUninitialize();
                    log_line("Exited cleanly");
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
    }
}
