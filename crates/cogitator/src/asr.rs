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
type Run = unsafe extern "C" fn(*mut c_void, *const f32, c_int, *const RunParams) -> c_int;
type RunParamsInit = unsafe extern "C" fn(*mut RunParams);
type Count = unsafe extern "C" fn(*const c_void) -> c_int;
type GetSegment = unsafe extern "C" fn(*const c_void, c_int, *mut RawSegment) -> c_int;
type SegmentInit = unsafe extern "C" fn(*mut RawSegment);

/// Mirrors `struct transcribe_run_params` of transcribe.cpp 0.3.x; always filled by `transcribe_run_params_init`.
#[repr(C)]
struct RunParams {
    struct_size: u64,
    task: c_int,
    timestamps: c_int,
    pnc: c_int,
    itn: c_int,
    diarize: c_int,
    language: *const c_char,
    target_language: *const c_char,
    keep_special_tags: bool,
    family: *const c_void,
    spec_k_drafts: i32,
    vocabulary: *const *const c_char,
    n_vocabulary: i32,
    prompt: *const c_char,
    prefix: *const c_char,
}

/// Mirrors `struct transcribe_segment`.
#[repr(C)]
struct RawSegment {
    struct_size: u64,
    t0_ms: i64,
    t1_ms: i64,
    first_word: c_int,
    n_words: c_int,
    first_token: c_int,
    n_tokens: c_int,
    text: *const c_char,
    speaker_id: i32,
}

const DIARIZE_ON: c_int = 2;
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
    n_segments: Count,
    get_segment: GetSegment,
    segment_init: SegmentInit,
    run_params_init: RunParamsInit,
    diarize: bool,
    free: Free,
    status_string: StatusString,
    version: String,
    // Declared last so it is dropped after the session is freed.
    _lib: Library,
}

// The session pointer is only touched behind a Mutex in the server, one call at a time.
unsafe impl Send for Transcriber {}

/// One stretch of speech. `speaker` is 1-based, or 0 when the model gave no attribution.
#[derive(Debug, Clone)]
pub struct Segment {
    pub start_ms: i64,
    pub end_ms: i64,
    pub speaker: u32,
    pub text: String,
}

#[derive(Debug)]
pub struct Transcript {
    pub segments: Vec<Segment>,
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
    /// `diarize` asks speaker-attributing models (MOSS-Transcribe-Diarize, Granite Speech 4.1 plus) to label speakers.
    pub fn open(lib_dir: &Path, model: &Path, diarize: bool) -> Result<Self, String> {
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
            let n_segments: libloading::Symbol<Count> = lib.get(b"transcribe_n_segments").map_err(|_| sym(b"transcribe_n_segments"))?;
            let get_segment: libloading::Symbol<GetSegment> = lib.get(b"transcribe_get_segment").map_err(|_| sym(b"transcribe_get_segment"))?;
            let segment_init: libloading::Symbol<SegmentInit> = lib.get(b"transcribe_segment_init").map_err(|_| sym(b"transcribe_segment_init"))?;
            let run_params_init: libloading::Symbol<RunParamsInit> =
                lib.get(b"transcribe_run_params_init").map_err(|_| sym(b"transcribe_run_params_init"))?;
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
                n_segments: *n_segments,
                get_segment: *get_segment,
                segment_init: *segment_init,
                run_params_init: *run_params_init,
                diarize,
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
        let mut params: RunParams = unsafe { std::mem::zeroed() };
        let params_ptr: *const RunParams = if self.diarize {
            unsafe { (self.run_params_init)(&mut params) };
            params.diarize = DIARIZE_ON;
            &params
        } else {
            std::ptr::null()
        };
        let st = unsafe { (self.run)(self.session, pcm.as_ptr(), n, params_ptr) };
        let text = c_string(unsafe { (self.full_text)(self.session) });
        let language = c_string(unsafe { (self.language)(self.session) });
        let segments = self.read_segments();
        match st {
            OK => Ok(Transcript { segments, text, language, warning: None }),
            OUTPUT_TRUNCATED | OUTPUT_REPETITION if !text.is_empty() => {
                let why = c_string(unsafe { (self.status_string)(st) });
                Ok(Transcript { segments, text, language, warning: Some(why) })
            }
            other => Err(c_string(unsafe { (self.status_string)(other) })),
        }
    }
}

impl Transcriber {
    fn read_segments(&self) -> Vec<Segment> {
        let count = unsafe { (self.n_segments)(self.session) }.max(0);
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let mut raw: RawSegment = unsafe { std::mem::zeroed() };
            unsafe { (self.segment_init)(&mut raw) };
            if unsafe { (self.get_segment)(self.session, i, &mut raw) } != OK || raw.text.is_null() {
                continue;
            }
            let text = c_string(raw.text).trim().to_string();
            if text.is_empty() {
                continue;
            }
            out.push(Segment { start_ms: raw.t0_ms, end_ms: raw.t1_ms, speaker: raw.speaker_id.max(0) as u32, text });
        }
        out
    }
}

impl Drop for Transcriber {
    fn drop(&mut self) {
        unsafe { (self.free)(self.session) };
    }
}
