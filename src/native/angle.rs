//! OpenGL ES through ANGLE: Metal (macOS), D3D11On12 (Windows).
//! Added for Geometry Rays. There is deliberately no fallback to native OpenGL.
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::PathBuf;

type Ptr = *mut c_void;
type Int = i32;
type Bool = u32;

const NONE: Int = 0x3038;

#[cfg(target_os = "macos")]
const LIBS: (&str, &str) = ("libEGL.dylib", "libGLESv2.dylib");
#[cfg(windows)]
const LIBS: (&str, &str) = ("libEGL.dll", "libGLESv2.dll");

// EGL_PLATFORM_ANGLE_TYPE_ANGLE = 0x3203
#[cfg(target_os = "macos")]
const PLATFORM: &[Int] = &[0x3203, 0x3489, NONE]; // Metal
#[cfg(windows)]
const PLATFORM: &[Int] = &[0x3203, 0x3208, NONE]; // D3D11 (D3D11on12 attribute 0x3488 is rejected by this ANGLE build)

#[cfg(unix)]
mod os {
    use super::*;
    extern "C" {
        fn dlopen(name: *const c_char, flags: i32) -> Ptr;
        fn dlsym(lib: Ptr, name: *const c_char) -> Ptr;
    }
    pub unsafe fn open(path: &std::path::Path) -> Ptr {
        use std::os::unix::ffi::OsStrExt;
        let c = CString::new(path.as_os_str().as_bytes()).unwrap();
        let flags = 0x2 | 0x8; // RTLD_NOW | RTLD_GLOBAL
        dlopen(c.as_ptr(), flags)
    }
    pub unsafe fn sym(lib: Ptr, name: &CStr) -> Ptr {
        dlsym(lib, name.as_ptr())
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    use winapi::um::libloaderapi::{GetProcAddress, LoadLibraryExW};
    pub unsafe fn open(path: &std::path::Path) -> Ptr {
        use std::os::windows::ffi::OsStrExt;
        let w: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        // LOAD_WITH_ALTERED_SEARCH_PATH: resolve dependencies next to the DLL
        LoadLibraryExW(w.as_ptr(), std::ptr::null_mut(), 0x8) as Ptr
    }
    pub unsafe fn sym(lib: Ptr, name: &CStr) -> Ptr {
        GetProcAddress(lib as _, name.as_ptr()) as Ptr
    }
}

/// Only absolute paths next to the app are searched, so a stray system copy
/// (or one in the current directory) is never picked up.
fn library_dir() -> PathBuf {
    let mut dirs = Vec::new();
    if let Some(d) = std::env::var_os("ANGLE_DIR") {
        dirs.push(PathBuf::from(d));
    }
    if let Some(exe) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) {
        dirs.push(exe.join("../Frameworks"));
        dirs.push(exe.join("angle"));
        dirs.push(exe);
    }
    dirs.iter()
        .find(|d| d.is_absolute() && d.join(LIBS.0).is_file() && d.join(LIBS.1).is_file())
        .unwrap_or_else(|| panic!("ANGLE libraries {:?} not found in {:?}. Run the fetch-angle script, then rebuild.", LIBS, dirs))
        .clone()
}

pub struct Angle {
    egl: Ptr,
    gles: Ptr,
    display: Ptr,
    surface: Ptr,
    context: Ptr,
}

macro_rules! egl_fn {
    ($lib:expr, $name:literal, fn($($a:ty),*) -> $r:ty) => {{
        let p = os::sym($lib, CStr::from_bytes_with_nul_unchecked(concat!($name, "\0").as_bytes()));
        assert!(!p.is_null(), concat!("missing EGL function ", $name));
        std::mem::transmute::<Ptr, unsafe extern "system" fn($($a),*) -> $r>(p)
    }};
}

impl Angle {
    /// `native_display`: unused (null); kept for the EGL platform call.
    /// `window`: CALayer* on macOS, HWND on Windows.
    pub unsafe fn new(native_display: Ptr, window: Ptr, samples: i32, swap_interval: i32) -> Angle {
        let dir = library_dir();
        let gles = os::open(&dir.join(LIBS.1));
        let egl = os::open(&dir.join(LIBS.0));
        assert!(!egl.is_null() && !gles.is_null(), "could not load ANGLE from {:?}", dir);

        let get_display = egl_fn!(egl, "eglGetProcAddress", fn(*const c_char) -> Ptr)(b"eglGetPlatformDisplayEXT\0".as_ptr() as _);
        assert!(!get_display.is_null(), "eglGetPlatformDisplayEXT unavailable");
        let get_display: unsafe extern "system" fn(u32, Ptr, *const Int) -> Ptr = std::mem::transmute(get_display);
        let display = get_display(0x3202, native_display, PLATFORM.as_ptr());

        let error = egl_fn!(egl, "eglGetError", fn() -> Int);
        let check = |ok: bool, what: &str| assert!(ok, "ANGLE: {} failed (EGL error {:#x})", what, error());

        check(!display.is_null(), "eglGetPlatformDisplayEXT");
        check(egl_fn!(egl, "eglInitialize", fn(Ptr, *mut Int, *mut Int) -> Bool)(display, std::ptr::null_mut(), std::ptr::null_mut()) != 0, "eglInitialize");
        check(egl_fn!(egl, "eglBindAPI", fn(u32) -> Bool)(0x30A0) != 0, "eglBindAPI");

        let attrs = [
            0x3033, 0x0004, // SURFACE_TYPE: WINDOW
            0x3040, 0x0040, // RENDERABLE_TYPE: ES3
            0x3024, 8, 0x3023, 8, 0x3022, 8, 0x3021, 8, // RGBA
            0x3025, 24, 0x3026, 8, // depth, stencil
            0x3031, if samples > 1 { samples } else { 0 },
            NONE,
        ];
        let (mut config, mut count) = (std::ptr::null_mut(), 0);
        let choose = egl_fn!(egl, "eglChooseConfig", fn(Ptr, *const Int, *mut Ptr, Int, *mut Int) -> Bool);
        check(choose(display, attrs.as_ptr(), &mut config, 1, &mut count) != 0 && count > 0, "eglChooseConfig");

        let surface = egl_fn!(egl, "eglCreateWindowSurface", fn(Ptr, Ptr, Ptr, *const Int) -> Ptr)(display, config, window, std::ptr::null());
        check(!surface.is_null(), "eglCreateWindowSurface");
        let ctx_attrs = [0x3098, 3, NONE]; // CONTEXT_CLIENT_VERSION 3
        let context = egl_fn!(egl, "eglCreateContext", fn(Ptr, Ptr, Ptr, *const Int) -> Ptr)(display, config, std::ptr::null_mut(), ctx_attrs.as_ptr());
        check(!context.is_null(), "eglCreateContext");
        check(egl_fn!(egl, "eglMakeCurrent", fn(Ptr, Ptr, Ptr, Ptr) -> Bool)(display, surface, surface, context) != 0, "eglMakeCurrent");
        egl_fn!(egl, "eglSwapInterval", fn(Ptr, Int) -> Bool)(display, swap_interval);

        let angle = Angle { egl, gles, display, surface, context };
        crate::native::gl::load_gl_funcs(|name| angle.proc_address(name));

        let renderer = crate::native::gl::glGetString(0x1F01);
        if !renderer.is_null() {
            eprintln!("Renderer: {}", CStr::from_ptr(renderer as _).to_string_lossy());
        }
        angle
    }

    unsafe fn proc_address(&self, name: &str) -> Option<unsafe extern "C" fn()> {
        let name = CString::new(name).unwrap();
        let mut p = os::sym(self.gles, &name);
        if p.is_null() {
            p = egl_fn!(self.egl, "eglGetProcAddress", fn(*const c_char) -> Ptr)(name.as_ptr());
        }
        (!p.is_null()).then(|| std::mem::transmute::<Ptr, unsafe extern "C" fn()>(p))
    }

    pub unsafe fn swap_buffers(&self) {
        egl_fn!(self.egl, "eglSwapBuffers", fn(Ptr, Ptr) -> Bool)(self.display, self.surface);
    }
}

impl Drop for Angle {
    fn drop(&mut self) {
        unsafe {
            let null = std::ptr::null_mut();
            egl_fn!(self.egl, "eglMakeCurrent", fn(Ptr, Ptr, Ptr, Ptr) -> Bool)(self.display, null, null, null);
            egl_fn!(self.egl, "eglDestroyContext", fn(Ptr, Ptr) -> Bool)(self.display, self.context);
            egl_fn!(self.egl, "eglDestroySurface", fn(Ptr, Ptr) -> Bool)(self.display, self.surface);
            egl_fn!(self.egl, "eglTerminate", fn(Ptr) -> Bool)(self.display);
        }
    }
}
