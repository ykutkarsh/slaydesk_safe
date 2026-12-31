use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::ptr::null_mut;
use windows::core::{w, IUnknown, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::Media::MediaFoundation::{
    IMFMediaSession, IMFMediaSource, IMFStreamDescriptor, IMFTopology, IMFVideoDisplayControl,
    MFCreateMediaSession, MFCreateSourceResolver, MFCreateTopology, MFCreateTopologyNode,
    MFCreateVideoRendererActivate, MFGetService, MFShutdown, MFStartup,
    MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, MESessionEnded, MFSTARTUP_FULL,
    MF_OBJECT_INVALID, MF_OBJECT_TYPE, MF_RESOLUTION_MEDIASOURCE, MF_TOPOLOGY_OUTPUT_NODE,
    MF_TOPOLOGY_SOURCESTREAM_NODE, MF_TOPONODE_PRESENTATION_DESCRIPTOR, MF_TOPONODE_SOURCE,
    MF_TOPONODE_STREAMID, MF_TOPONODE_STREAM_DESCRIPTOR, MF_VERSION, MR_VIDEO_RENDER_SERVICE,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, EnumWindows, FindWindowExW, FindWindowW,
    GetClientRect, PeekMessageW, PostQuitMessage, RegisterClassW, SendMessageTimeoutW, SetParent,
    ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, MSG, PM_REMOVE, SMTO_NORMAL, SW_SHOW,
    WM_DESTROY, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};

fn log_line(msg: &str) {
    println!("{msg}");
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open("livewall.log")
    {
        let _ = writeln!(f, "{msg}");
    }
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if let Ok(shell_dll) = FindWindowExW(hwnd, None, w!("SHELLDLL_DefView"), PCWSTR::null()) {
        if !shell_dll.is_invalid() && shell_dll.0 != null_mut() {
            let workerw_ptr = lparam.0 as *mut HWND;
            if let Ok(next_workerw) = FindWindowExW(None, hwnd, w!("WorkerW"), PCWSTR::null()) {
                if !next_workerw.is_invalid() && next_workerw.0 != null_mut() {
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
    if progman.is_invalid() || progman.0 == null_mut() {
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
    let _ = EnumWindows(Some(enum_windows_proc), LPARAM(&mut workerw as *mut HWND as isize));
    if !workerw.is_invalid() && workerw.0 != null_mut() {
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

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut _attach = false;
    let mut video_path: Option<String> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--attach" => {
                _attach = true;
                i += 1;
            }
            "--video" => {
                if i + 1 < args.len() {
                    video_path = Some(args[i + 1].clone());
                    i += 2;
                } else {
                    eprintln!("Missing value for --video");
                    return;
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
    let Some(video_path) = video_path else {
        eprintln!("Usage: slaydesk_safe [--attach] --video <video_path>");
        return;
    };
    let video_path = &video_path;
    if !Path::new(video_path).exists() {
        eprintln!("Video file not found: {video_path}");
        return;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();

        let class_name = w!("SlayDeskSafeWindow");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: HINSTANCE(null_mut()),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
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
        .unwrap();

        if let Some(workerw) = find_workerw() {
            let _ = SetParent(hwnd, workerw);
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

        let session: IMFMediaSession = MFCreateMediaSession(None).unwrap();
        let resolver = MFCreateSourceResolver().unwrap();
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
        ) -> windows::core::HRESULT = std::mem::transmute(*vtbl.add(3));
        create_obj_from_url(
            resolver.as_raw(),
            PCWSTR(hpath.as_ptr()),
            MF_RESOLUTION_MEDIASOURCE.0 as u32,
            null_mut(),
            &mut obj_type,
            &mut source_unk,
        )
        .unwrap();
        let source_unk = source_unk.unwrap();
        let source: IMFMediaSource = source_unk.cast().unwrap();

        let pd = source.CreatePresentationDescriptor().unwrap();
        let stream_count = pd.GetStreamDescriptorCount().unwrap();

        let topology: IMFTopology = MFCreateTopology().unwrap();
        for i in 0..stream_count {
            let mut selected = BOOL(0);
            let mut sd: Option<IMFStreamDescriptor> = None;
            pd.GetStreamDescriptorByIndex(i, &mut selected, &mut sd).unwrap();
            let sd = sd.unwrap();
            if selected.as_bool() {
                let src_node = MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE).unwrap();
                src_node.SetUnknown(&MF_TOPONODE_SOURCE, &source).unwrap();
                src_node
                    .SetUnknown(&MF_TOPONODE_PRESENTATION_DESCRIPTOR, &pd)
                    .unwrap();
                src_node
                    .SetUnknown(&MF_TOPONODE_STREAM_DESCRIPTOR, &sd)
                    .unwrap();

                let out_node = MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE).unwrap();
                let activate = MFCreateVideoRendererActivate(hwnd).unwrap();
                out_node.SetObject(&activate).unwrap();
                out_node.SetUINT32(&MF_TOPONODE_STREAMID, 0).unwrap();

                topology.AddNode(&src_node).unwrap();
                topology.AddNode(&out_node).unwrap();
                src_node.ConnectOutput(0, &out_node, 0).unwrap();
            }
        }

        session.SetTopology(0, &topology).unwrap();
        let start_pos = Default::default();
        session.Start(std::ptr::null(), &start_pos).unwrap();
        log_line("Playback started");

        let mut display: Option<IMFVideoDisplayControl> = None;
        let mut msg = MSG::default();
        loop {
            let mut did_work = false;
            while let Ok(event) = session.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(1)) {
                did_work = true;
                if let Ok(t) = event.GetType() {
                    if t == MESessionEnded.0 as u32 {
                        let _ = session.Start(std::ptr::null(), &start_pos);
                    }
                }
            }
            if display.is_none() {
                let mut ctrl_ptr: *mut std::ffi::c_void = null_mut();
                if MFGetService(
                    &session,
                    &MR_VIDEO_RENDER_SERVICE,
                    &IMFVideoDisplayControl::IID,
                    &mut ctrl_ptr,
                )
                .is_ok()
                    && !ctrl_ptr.is_null()
                {
                    let ctrl = IMFVideoDisplayControl::from_raw(ctrl_ptr);
                    let _ = ctrl.SetVideoWindow(hwnd);
                    let _ = ctrl.SetVideoPosition(std::ptr::null(), &rect);
                    display = Some(ctrl);
                }
            }
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                did_work = true;
                if msg.message == WM_DESTROY {
                    let _ = session.Shutdown();
                    let _ = MFShutdown();
                    CoUninitialize();
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !did_work {
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
        }
    }
}
