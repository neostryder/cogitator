//! Speech-to-text through the transcribe.cpp shared library, loaded at run time so Cogitator builds without it.
//! The library comes from the pinned `transcribe-cpp` engine artifact; this module only needs its C ABI.

use libloading::Library;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;

const OK: c_int = 0;
const OUTPUT_TRUNCATED: c_int = 18;
const OUTPUT_REPETITION: c_int = 19;

type InitBackends = unsafe extern "C" fn(*const c_char) -> c_int;
type Open = unsafe extern "C" fn(*const c_char, *const c_void, *const c_void, *mut *mut c_void) -> c_int;
type Run = unsafe extern "C" fn(*mut c_void, *const f32, c_int, *const c_void) -> c_int;
type Text = unsafe extern "C" fn(*const c_void) -> *const c_char;
type Free = unsafe extern "C" fn(*mut c_void);
type StatusString = unsafe extern "C" fn(c_int) -> *const c_char;
type Version = unsafe extern "C" fn() -> *const c_char;

/// One loaded model and its session. A session is single-threaded, so callers serialize access.
pub struct Transcriber {
    session: *mut c_void,
    run: Run,
    full_text: Text,
    language: Text,
    free: Free,
    status_string: StatusString,
    version: String,
    // Declared last so it is dropped after the session is freed.
    _lib: Library,
}

// The session pointer is only touched behind a Mutex in the server, one call at a time.
unsafe impl Send for Transcriber {}

#[derive(Debug)]
pub struct Transcript {
    pub text: String,
    pub language: String,
    /// Set when the library stopped early but still returned text (truncated or looping output).
    pub warning: Option<String>,
}

fn c_string(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

impl Transcriber {
    /// `lib_dir` holds `transcribe.dll` (or the platform equivalent) and its backend modules.
    pub fn open(lib_dir: &Path, model: &Path) -> Result<Self, String> {
        let file = if cfg!(windows) {
            "transcribe.dll"
        } else if cfg!(target_os = "macos") {
            "libtranscribe.dylib"
        } else {
            "libtranscribe.so"
        };
        let lib_path = lib_dir.join(file);
        #[cfg(windows)]
        {
            // ggml loads its backends with plain LoadLibrary, which skips the backend's own folder, so the CUDA
            // backend would not find cudart and cublas beside it. SetDllDirectoryW adds that folder to the search.
            use std::os::windows::ffi::OsStrExt;
            unsafe extern "system" {
                fn SetDllDirectoryW(path: *const u16) -> i32;
            }
            let wide: Vec<u16> = lib_dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            unsafe { SetDllDirectoryW(wide.as_ptr()) };
        }
        #[cfg(windows)]
        let lib = unsafe {
            // 0x8 is LOAD_WITH_ALTERED_SEARCH_PATH: the library's own folder is searched for ggml.dll and the backends.
            libloading::os::windows::Library::load_with_flags(&lib_path, 0x8).map(Library::from)
        };
        #[cfg(not(windows))]
        let lib = unsafe { Library::new(&lib_path) };
        let lib = lib.map_err(|e| format!("loading {}: {e}", lib_path.display()))?;

        unsafe {
            let sym = |name: &[u8]| format!("{} is missing from {}", String::from_utf8_lossy(name), lib_path.display());
            let init: libloading::Symbol<InitBackends> = lib.get(b"transcribe_init_backends").map_err(|_| sym(b"transcribe_init_backends"))?;
            let open: libloading::Symbol<Open> = lib.get(b"transcribe_open").map_err(|_| sym(b"transcribe_open"))?;
            let run: libloading::Symbol<Run> = lib.get(b"transcribe_run").map_err(|_| sym(b"transcribe_run"))?;
            let full_text: libloading::Symbol<Text> = lib.get(b"transcribe_full_text").map_err(|_| sym(b"transcribe_full_text"))?;
            let language: libloading::Symbol<Text> =
                lib.get(b"transcribe_detected_language").map_err(|_| sym(b"transcribe_detected_language"))?;
            let free: libloading::Symbol<Free> = lib.get(b"transcribe_session_free").map_err(|_| sym(b"transcribe_session_free"))?;
            let status_string: libloading::Symbol<StatusString> =
                lib.get(b"transcribe_status_string").map_err(|_| sym(b"transcribe_status_string"))?;
            let version: libloading::Symbol<Version> = lib.get(b"transcribe_version").map_err(|_| sym(b"transcribe_version"))?;

            let dir = CString::new(lib_dir.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
            let st = init(dir.as_ptr());
            if st != OK {
                return Err(format!("starting the backends failed: {}", c_string(status_string(st))));
            }
            let path = CString::new(model.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
            let mut session: *mut c_void = std::ptr::null_mut();
            let st = open(path.as_ptr(), std::ptr::null(), std::ptr::null(), &mut session);
            if st != OK || session.is_null() {
                return Err(format!("loading {} failed: {}", model.display(), c_string(status_string(st))));
            }
            Ok(Self {
                session,
                run: *run,
                full_text: *full_text,
                language: *language,
                free: *free,
                status_string: *status_string,
                version: c_string(version()),
                _lib: lib,
            })
        }
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    /// `pcm` is mono 16 kHz float samples in [-1, 1].
    pub fn transcribe(&mut self, pcm: &[f32]) -> Result<Transcript, String> {
        if pcm.is_empty() {
            return Err("the audio has no samples".into());
        }
        let n = c_int::try_from(pcm.len()).map_err(|_| "the audio is too long".to_string())?;
        let st = unsafe { (self.run)(self.session, pcm.as_ptr(), n, std::ptr::null()) };
        let text = c_string(unsafe { (self.full_text)(self.session) });
        let language = c_string(unsafe { (self.language)(self.session) });
        match st {
            OK => Ok(Transcript { text, language, warning: None }),
            OUTPUT_TRUNCATED | OUTPUT_REPETITION if !text.is_empty() => {
                let why = c_string(unsafe { (self.status_string)(st) });
                Ok(Transcript { text, language, warning: Some(why) })
            }
            other => Err(c_string(unsafe { (self.status_string)(other) })),
        }
    }
}

impl Drop for Transcriber {
    fn drop(&mut self) {
        unsafe { (self.free)(self.session) };
    }
}
