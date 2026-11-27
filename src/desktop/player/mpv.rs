//! The libmpv client and software-rendering APIs used by the embedded player.
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::Path,
    ptr,
};

use eframe::egui::{Color32, ColorImage};
use libloading::Library;

type Handle = *mut c_void;

#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
}

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

impl RenderParam {
    fn new<T>(kind: c_int, data: *const T) -> Self {
        Self {
            kind,
            data: data.cast_mut().cast(),
        }
    }

    const END: Self = Self {
        kind: 0,
        data: ptr::null_mut(),
    };
}

macro_rules! api {
    ($($name:ident($($argument:ty),*) $(-> $result:ty)?;)*) => {
        struct Api {
            $($name: unsafe extern "C" fn($($argument),*) $(-> $result)?,)*
            _library: Library,
        }

        impl Api {
            fn load() -> Result<Self, String> {
                let names: &[&str] = if cfg!(target_os = "windows") {
                    &["mpv-2.dll", "libmpv-2.dll"]
                } else if cfg!(target_os = "macos") {
                    &["libmpv.2.dylib"]
                } else {
                    &["libmpv.so.2"]
                };
                for name in names {
                    // Keep the library alive for every use of its function pointers.
                    if let Ok(library) = unsafe { Library::new(name) } {
                        return unsafe {
                            Ok(Self {
                                $($name: *library.get(concat!(stringify!($name), "\0").as_bytes())
                                    .map_err(|e| format!("Incompatible libmpv: {e}"))?,)*
                                _library: library,
                            })
                        };
                    }
                }
                Err("Install libmpv 0.42 or later to play recordings.".into())
            }
        }
    };
}

api! {
    mpv_create() -> Handle;
    mpv_initialize(Handle) -> c_int;
    mpv_terminate_destroy(Handle);
    mpv_error_string(c_int) -> *const c_char;
    mpv_set_option_string(Handle, *const c_char, *const c_char) -> c_int;
    mpv_set_property_string(Handle, *const c_char, *const c_char) -> c_int;
    mpv_get_property_string(Handle, *const c_char) -> *mut c_char;
    mpv_free(*mut c_void);
    mpv_command(Handle, *const *const c_char) -> c_int;
    mpv_wait_event(Handle, f64) -> *const Event;
    mpv_render_context_create(*mut Handle, Handle, *mut RenderParam) -> c_int;
    mpv_render_context_update(Handle) -> u64;
    mpv_render_context_render(Handle, *mut RenderParam) -> c_int;
    mpv_render_context_free(Handle);
}

// Created, used and destroyed on the playback worker.
pub(super) struct Mpv {
    api: Api,
    client: Handle,
    render: Handle,
    pixels: Vec<u32>,
}

pub(super) enum PlaybackEvent {
    Loaded,
    Ended,
}

impl Mpv {
    pub(super) fn open(path: &Path) -> Result<Self, String> {
        let api = Api::load()?;
        let client = unsafe { (api.mpv_create)() };
        if client.is_null() {
            return Err("Could not create the decoder.".into());
        }
        let mut player = Self {
            api,
            client,
            render: ptr::null_mut(),
            pixels: Vec::new(),
        };
        for (name, value) in [
            (c"config", c"no"),
            (c"load-scripts", c"no"),
            (c"ytdl", c"no"),
            (c"autoload-files", c"no"),
            (c"resume-playback", c"no"),
            (c"vo", c"libmpv"),
            (c"idle", c"yes"),
            (c"keep-open", c"yes"),
            // Give the TS demuxer preroll to find a keyframe before an exact seek.
            (c"hr-seek-demuxer-offset", c"1"),
            (c"pause", c"yes"),
            (c"osd-level", c"0"),
            (c"flatten-editions", c"yes"),
            (c"track-auto-selection", c"no"),
        ] {
            let result = unsafe {
                (player.api.mpv_set_option_string)(client, name.as_ptr(), value.as_ptr())
            };
            player.check(result).map_err(|error| {
                format!(
                    "Could not configure libmpv ({}): {error}",
                    name.to_string_lossy()
                )
            })?;
        }
        player.check(unsafe { (player.api.mpv_initialize)(client) })?;

        // MPV_RENDER_PARAM_API_TYPE
        let mut params = [RenderParam::new(1, c"sw".as_ptr()), RenderParam::END];
        let result = unsafe {
            (player.api.mpv_render_context_create)(&mut player.render, client, params.as_mut_ptr())
        };
        player.check(result)?;
        let absolute = std::path::absolute(path).map_err(|error| error.to_string())?;
        let path = CString::new(absolute.as_os_str().as_encoded_bytes())
            .map_err(|_| "The capture path contains a zero byte.")?;
        player.command([c"loadfile", &path])?;
        Ok(player)
    }

    fn check(&self, status: c_int) -> Result<(), String> {
        if status >= 0 {
            return Ok(());
        }
        let text = unsafe { CStr::from_ptr((self.api.mpv_error_string)(status)) };
        Err(text.to_string_lossy().into_owned())
    }

    pub(super) fn set(&self, name: &CStr, value: &str) -> Result<(), String> {
        let value = CString::new(value).map_err(|error| error.to_string())?;
        self.check(unsafe {
            (self.api.mpv_set_property_string)(self.client, name.as_ptr(), value.as_ptr())
        })
    }

    pub(super) fn property(&self, name: &CStr) -> Option<String> {
        let value = unsafe { (self.api.mpv_get_property_string)(self.client, name.as_ptr()) };
        if value.is_null() {
            return None;
        }
        let text = unsafe { CStr::from_ptr(value) }
            .to_string_lossy()
            .into_owned();
        unsafe { (self.api.mpv_free)(value.cast()) };
        Some(text)
    }

    pub(super) fn seek(&self, seconds: f64) -> Result<(), String> {
        let seconds = CString::new(seconds.to_string()).map_err(|error| error.to_string())?;
        self.command([c"seek", &seconds, c"absolute+exact"])
    }

    fn command<const N: usize>(&self, args: [&CStr; N]) -> Result<(), String> {
        let args: Vec<_> = args
            .into_iter()
            .map(CStr::as_ptr)
            .chain([ptr::null()])
            .collect();
        self.check(unsafe { (self.api.mpv_command)(self.client, args.as_ptr()) })
    }

    pub(super) fn poll_event(&self) -> Result<Option<PlaybackEvent>, String> {
        loop {
            // Event data is borrowed only until the next wait_event call.
            let event = unsafe { &*(self.api.mpv_wait_event)(self.client, 0.0) };
            match event.id {
                0 => return Ok(None),                       // MPV_EVENT_NONE
                1 => return Ok(Some(PlaybackEvent::Ended)), // MPV_EVENT_SHUTDOWN
                7 => {
                    // MPV_EVENT_END_FILE
                    let end = unsafe { &*event.data.cast::<EndFile>() };
                    self.check(end.error)?;
                    return Ok(Some(PlaybackEvent::Ended));
                }
                8 => return Ok(Some(PlaybackEvent::Loaded)), // MPV_EVENT_FILE_LOADED
                _ => {}
            }
        }
    }

    pub(super) fn frame(&mut self) -> Result<Option<ColorImage>, String> {
        const WIDTH: usize = 960;
        const HEIGHT: usize = 540;
        // MPV_RENDER_UPDATE_FRAME
        if unsafe { (self.api.mpv_render_context_update)(self.render) } & 1 == 0 {
            return Ok(None);
        }
        self.pixels.resize(WIDTH * HEIGHT, 0);
        let size = [WIDTH as c_int, HEIGHT as c_int];
        let stride = WIDTH * size_of::<u32>();
        let block: c_int = 0;
        let mut params = [
            RenderParam::new(12, &block),                   // BLOCK_FOR_TARGET_TIME
            RenderParam::new(17, &size),                    // SW_SIZE
            RenderParam::new(18, c"rgb0".as_ptr()),         // SW_FORMAT
            RenderParam::new(19, &stride),                  // SW_STRIDE
            RenderParam::new(20, self.pixels.as_mut_ptr()), // SW_POINTER
            RenderParam::END,
        ];
        self.check(unsafe {
            (self.api.mpv_render_context_render)(self.render, params.as_mut_ptr())
        })?;
        let pixels = self
            .pixels
            .iter()
            .map(|pixel| {
                let [r, g, b, _] = pixel.to_ne_bytes();
                Color32::from_rgb(r, g, b)
            })
            .collect();
        Ok(Some(ColorImage::new([WIDTH, HEIGHT], pixels)))
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        unsafe {
            if !self.render.is_null() {
                (self.api.mpv_render_context_free)(self.render);
            }
            (self.api.mpv_terminate_destroy)(self.client);
        }
    }
}
