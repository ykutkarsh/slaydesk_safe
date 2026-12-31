let hpath = HSTRING::from(video_path);
        let mut obj_type = windows::Win32::Media::MediaFoundation::MF_OBJECT_INVALID;
        let mut source_unk: Option<IUnknown> = None;

        let vtbl = *(resolver.as_raw() as *const *const usize);
        let create_obj_from_url: unsafe extern "system" fn(
            *mut std::ffi::c_void,
            PCWSTR,
            u32,
            *mut std::ffi::c_void,
            *mut windows::Win32::Media::MediaFoundation::MF_OBJECT_TYPE,
            *mut Option<IUnknown>,
        ) -> windows::core::HRESULT = std::mem::transmute(*vtbl.add(3));

        let hr = create_obj_from_url(
            resolver.as_raw(),
            PCWSTR(hpath.as_ptr()),
            MF_RESOLUTION_MEDIASOURCE.0 as u32,
            null_mut(),
            &mut obj_type,
            &mut source_unk,
        );

        if let Err(err) = hr.ok() {
            log_line(&format!("WARN: CreateObjectFromURL failed: {err:?}"));
        } else if let Some(unk) = source_unk {
            if let Ok(source) = unk.cast::<IMFMediaSource>() {
                match build_topology(&source, hwnd) {
                    Ok(topology) => {
                        if let Err(err) = session.SetTopology(0, &topology) {
                            log_line(&format!("WARN: SetTopology failed: {err:?}"));
                        }
                    }
                    Err(err) => log_line(&format!("WARN: {err}")),
                }
                let _ = source.Shutdown();
            }
        }
