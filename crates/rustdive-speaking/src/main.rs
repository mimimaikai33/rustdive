//! On-device speech recognition helper for RustDive.
//!
//! This is a pure Rust binary that talks to Apple's Speech and AVFoundation
//! frameworks through the Objective-C runtime. It replaces the old Swift helper
//! while keeping the same command line contract the service already uses:
//! `--ask`, `FILE [LOCALE]`, and `--file FILE --locale XX --stream`.
//!
//! It is intentionally a separate executable: SFSpeechRecognizer needs a
//! run loop and the bundle's Info.plist usage descriptions, and the service
//! spawns this binary next to itself.

use serde_json::{Value, json};
use std::ffi::{CString, c_char, c_void};
use std::time::Instant;

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("rustdive-speech is macOS only.");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
mod ffi {
    use super::*;
    pub type Id = *const c_void;
    pub type Sel = *const c_void;

    #[link(name = "objc")]
    unsafe extern "C" {
        pub fn objc_getClass(name: *const c_char) -> Id;
        pub fn sel_registerName(name: *const c_char) -> Sel;
        pub fn objc_msgSend();
    }
    #[link(name = "Foundation", kind = "framework")]
    unsafe extern "C" {
        /// An exported NSString constant, not a function. Declaring it as a
        /// function made the run loop jump into the data and die with SIGBUS.
        pub static NSDefaultRunLoopMode: Id;
    }
    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {
        /// The media type for audio capture; read so the linker keeps
        /// AVFoundation in the binary and `AVCaptureDevice` is registered.
        pub static AVMediaTypeAudio: Id;
    }
    #[link(name = "Speech", kind = "framework")]
    unsafe extern "C" {
        /// A symbol from Speech, and the reason it is here: a framework that
        /// nothing references is dropped by the linker, its classes are never
        /// registered, and `objc_getClass("SFSpeechRecognizer")` returns null.
        /// Every call on the null class then answers zero, which reads as
        /// "notDetermined" forever and no dialog ever appears.
        pub static SFSpeechErrorDomain: Id;
    }

    macro_rules! send {
        ($name:ident, ($($a:ident : $t:ty),*) -> $r:ty) => {
            pub unsafe fn $name(obj: Id, sel_name: &str $(, $a: $t)*) -> $r {
                let sel = unsafe { ffi::sel_registerName(CString::new(sel_name).unwrap().as_ptr()) };
                let f: unsafe extern "C" fn(Id, Sel $(, $t)*) -> $r =
                    unsafe { std::mem::transmute(ffi::objc_msgSend as unsafe extern "C" fn()) };
                unsafe { f(obj, sel $(, $a)*) }
            }
        };
    }
    send!(s_id, () -> Id);
    send!(s_void, () -> ());
    send!(s_id_id, (a: Id) -> Id);
    send!(s_id_id_id, (a: Id, b: Id) -> Id);
    send!(s_bool, () -> bool);
    send!(s_i64, () -> i64);
    send!(s_f64_f64, (a: f64) -> Id);
    send!(s_void_bool, (a: bool) -> ());
    send!(s_void_id, (a: Id) -> ());
    send!(s_bool_err, (err: *mut Id) -> bool);
    send!(s_id_u64, (a: u64) -> Id);
    send!(s_f64, () -> f64);
    send!(s_u64, () -> u64);
    send!(s_void_u64, (a: u64) -> ());
    send!(s_void_tap, (bus: u64, size: u32, format: Id, block: Id) -> ());

    pub fn class(name: &str) -> Id {
        let Ok(c) = CString::new(name) else {
            return std::ptr::null();
        };
        unsafe { ffi::objc_getClass(c.as_ptr()) }
    }
    pub fn sel(name: &str) -> Sel {
        let Ok(c) = CString::new(name) else {
            return std::ptr::null();
        };
        unsafe { ffi::sel_registerName(c.as_ptr()) }
    }
    pub fn nsstring(s: &str) -> Id {
        let c = CString::new(s).unwrap_or_else(|_| CString::new("").unwrap());
        let cls = class("NSString");
        let alloc = unsafe { s_id(cls, "alloc") };
        unsafe { s_id_id(alloc, "initWithUTF8String:", c.as_ptr() as Id) }
    }
    pub fn drop_obj(o: Id) {
        if !o.is_null() {
            unsafe { s_void(o, "release") };
        }
    }
}

#[cfg(target_os = "macos")]
use ffi::*;

#[cfg(target_os = "macos")]
fn run_loop(seconds: f64) {
    let mode = unsafe { ffi::NSDefaultRunLoopMode };
    let until = unsafe { s_f64_f64(class("NSDate"), "dateWithTimeIntervalSinceNow:", seconds) };
    let obj = unsafe { s_id(class("NSRunLoop"), "currentRunLoop") };
    let sel = sel("runMode:beforeDate:");
    let f: unsafe extern "C" fn(Id, Sel, Id, Id) -> bool =
        unsafe { std::mem::transmute(ffi::objc_msgSend as unsafe extern "C" fn()) };
    let _ = unsafe { f(obj, sel, mode, until) };
}

#[cfg(target_os = "macos")]
fn auth_status() -> i64 {
    let cls = class("SFSpeechRecognizer");
    unsafe { s_i64(cls, "authorizationStatus") }
}

/// Speech permission: when the system has not asked yet, ask now and wait for
/// the answer. Reading the status alone returned "notDetermined" forever and
/// the first sentence failed instead of showing the one dialog that grants it.
#[cfg(target_os = "macos")]
fn ensure_speech_allowed() -> i64 {
    let mut status = auth_status();
    if status == 0 {
        let cls = class("SFSpeechRecognizer");
        let block = unsafe { make_ask_block() };
        unsafe {
            let sel = sel("requestAuthorization:");
            let f: unsafe extern "C" fn(Id, Sel, Id) =
                std::mem::transmute(ffi::objc_msgSend as unsafe extern "C" fn());
            f(cls, sel, block);
        }
        let started = Instant::now();
        while status == 0 && started.elapsed().as_secs_f64() < 60.0 {
            run_loop(0.02);
            status = auth_status();
        }
    }
    status
}

#[cfg(target_os = "macos")]
fn status_name(s: i64) -> &'static str {
    match s {
        0 => "notDetermined",
        1 => "restricted",
        2 => "denied",
        3 => "authorized",
        _ => "unknown",
    }
}

#[cfg(target_os = "macos")]
fn recognizable(locale: &str) -> Option<Id> {
    let loc = nsstring(locale);
    let loc_obj = unsafe {
        let cls = class("NSLocale");
        let alloc = s_id(cls, "alloc");
        s_id_id(alloc, "initWithLocaleIdentifier:", loc)
    };
    let cls = class("SFSpeechRecognizer");
    let alloc = unsafe { s_id(cls, "alloc") };
    let rec = unsafe { s_id_id(alloc, "initWithLocale:", loc_obj) };
    drop_obj(loc);
    drop_obj(loc_obj);
    if rec.is_null() { None } else { Some(rec) }
}

#[cfg(target_os = "macos")]
fn supports_on_device(rec: Id) -> bool {
    unsafe { s_bool(rec, "supportsOnDeviceRecognition") }
}

#[cfg(target_os = "macos")]
fn emit(v: &Value, flush: bool) {
    let text = serde_json::to_string(v).unwrap_or_else(|_| "{}".into());
    if flush {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{text}");
        let _ = out.flush();
    } else {
        println!("{text}");
    }
}

#[cfg(target_os = "macos")]
fn fail(msg: &str, streaming: bool) -> ! {
    emit(&json!({"ok": false, "error": msg}), streaming);
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
#[derive(Default)]
struct SpeechState {
    text: Option<String>,
    error: Option<String>,
    final_flag: bool,
}

#[cfg(target_os = "macos")]
static SPEECH: std::sync::Mutex<Option<SpeechState>> = std::sync::Mutex::new(None);

#[cfg(target_os = "macos")]
fn speech_state() -> std::sync::MutexGuard<'static, Option<SpeechState>> {
    SPEECH.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(target_os = "macos")]
fn take_result() -> (String, Option<String>, bool) {
    let mut guard = speech_state();
    let Some(state) = guard.as_mut() else {
        return (String::new(), None, false);
    };
    let text = state.text.take().unwrap_or_default();
    let err = state.error.take();
    let ended = state.final_flag;
    state.final_flag = false;
    (text, err, ended)
}

#[cfg(target_os = "macos")]
unsafe fn recognition_task(rec: Id, request: Id) -> Id {
    let block = unsafe { make_block() };
    unsafe {
        s_id_id_id(
            rec,
            "recognitionTaskWithRequest:resultHandler:",
            request,
            block,
        )
    }
}

/// The layout of an Objective-C block. Every block here captures nothing, so
/// each one is a global block: shared, never copied, never freed.
#[cfg(target_os = "macos")]
#[repr(C)]
struct BlockLayout {
    isa: Id,
    flags: i32,
    reserved: i32,
    invoke: *const c_void,
    descriptor: *const BlockDescriptor,
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct BlockDescriptor {
    reserved: u64,
    size: u64,
}

#[cfg(target_os = "macos")]
static BLOCK_DESCRIPTOR: BlockDescriptor = BlockDescriptor {
    reserved: 0,
    size: std::mem::size_of::<BlockLayout>() as u64,
};

/// BLOCK_IS_GLOBAL: what `_Block_copy` reads first. Without it a block is
/// treated as a stack block and copied by reading its descriptor — which the
/// old hand-built blocks did not have, so any framework that copies its
/// handler would have read a null pointer.
#[cfg(target_os = "macos")]
const BLOCK_IS_GLOBAL: i32 = 1 << 28;

#[cfg(target_os = "macos")]
unsafe extern "C" {
    /// The class object every global block points at. `class("NSGlobalBlock")`
    /// looks plausible and returned null here — `objc_retain` on the block
    /// then died at address 0x20 inside
    /// `recognitionTaskWithRequest:resultHandler:`. This symbol is the class
    /// object the compiler itself uses for global blocks.
    static _NSConcreteGlobalBlock: c_void;
}

#[cfg(target_os = "macos")]
unsafe fn global_block(invoke: *const c_void) -> Id {
    let isa = std::ptr::addr_of!(_NSConcreteGlobalBlock) as Id;
    let block = Box::leak(Box::new(BlockLayout {
        isa,
        flags: BLOCK_IS_GLOBAL,
        reserved: 0,
        invoke,
        descriptor: &BLOCK_DESCRIPTOR,
    }));
    block as *const BlockLayout as Id
}

#[cfg(target_os = "macos")]
unsafe fn make_block() -> Id {
    extern "C" fn invoke(_block: Id, result: Id, error: Id) {
        unsafe {
            let mut guard = speech_state();
            let state = guard.get_or_insert_with(SpeechState::default);
            if !error.is_null() {
                let d = s_id(error, "localizedDescription");
                if let Some(s) = nsstring_to_string(d) {
                    state.error = Some(s);
                }
                state.final_flag = true;
                return;
            }
            if result.is_null() {
                return;
            }
            let final_flag = s_bool(result, "isFinal");
            let best = s_id(result, "bestTranscription");
            let text = s_id(best, "formattedString");
            if let Some(t) = nsstring_to_string(text) {
                state.text = Some(t);
                if final_flag {
                    state.final_flag = true;
                }
            }
        }
    }
    unsafe { global_block(invoke as extern "C" fn(Id, Id, Id) as *const c_void) }
}

/// The request the audio tap appends buffers to. A global because the tap
/// block captures nothing, and the block ABI for a capture would need a
/// descriptor and a copy helper.
#[cfg(target_os = "macos")]
static TAP_REQUEST: std::sync::atomic::AtomicPtr<c_void> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

#[cfg(target_os = "macos")]
unsafe fn make_tap_block() -> Id {
    use std::sync::atomic::Ordering;
    extern "C" fn invoke(_block: Id, buffer: Id, _when: Id) {
        if buffer.is_null() {
            return;
        }
        let req = TAP_REQUEST.load(Ordering::SeqCst);
        if req.is_null() {
            return;
        }
        unsafe { s_void_id(req, "appendAudioPCMBuffer:", buffer) };
    }
    unsafe { global_block(invoke as extern "C" fn(Id, Id, Id) as *const c_void) }
}

/// How long partial results may stay unchanged before the sentence counts as
/// finished and the request is closed with `endAudio`.
#[cfg(target_os = "macos")]
const TURN_SILENCE_S: f64 = 0.65;
/// After `endAudio`, how long the recognizer gets to send its final result
/// before the last partial is taken as the sentence.
#[cfg(target_os = "macos")]
const FINAL_GRACE_S: f64 = 2.5;

/// Live recognition from the microphone, one utterance.
///
/// The audio engine's input node feeds an `SFSpeechAudioBufferRecognitionRequest`
/// buffer by buffer; partial results are printed as they arrive, and the
/// sentence ends after `TURN_SILENCE_S` without a new partial or when the
/// recognizer closes the request itself. The last line always carries
/// `"final": true`, so the service never waits for a line that will not come.
#[cfg(target_os = "macos")]
fn stream_microphone(locale: &str) -> ! {
    use std::sync::atomic::Ordering;
    let started = Instant::now();
    let Some(rec) = recognizable(locale) else {
        fail(&format!("No speech recognizer for {locale}"), true);
    };
    if !supports_on_device(rec) {
        fail(&format!("No on-device recognition for {locale}"), true);
    }

    let request_cls = class("SFSpeechAudioBufferRecognitionRequest");
    let alloc = unsafe { s_id(request_cls, "alloc") };
    let request = unsafe { s_id(alloc, "init") };
    if request.is_null() {
        fail("Speech request could not be created", true);
    }
    unsafe {
        s_void_bool(request, "setShouldReportPartialResults:", true);
        s_void_bool(request, "setRequiresOnDeviceRecognition:", true);
    }

    let engine_cls = class("AVAudioEngine");
    let engine = unsafe { s_id(s_id(engine_cls, "alloc"), "init") };
    if engine.is_null() {
        fail("Audio engine could not be created", true);
    }
    let input = unsafe { s_id(engine, "inputNode") };
    let format = if input.is_null() {
        std::ptr::null()
    } else {
        unsafe { s_id_u64(input, "outputFormatForBus:", 0) }
    };
    let rate = if format.is_null() {
        0.0
    } else {
        unsafe { s_f64(format, "sampleRate") }
    };
    let channels = if format.is_null() {
        0
    } else {
        unsafe { s_u64(format, "channelCount") }
    };
    if rate <= 0.0 || channels == 0 {
        fail("No microphone input is available", true);
    }

    TAP_REQUEST.store(request as *mut c_void, Ordering::SeqCst);
    let tap = unsafe { make_tap_block() };
    unsafe {
        s_void_tap(
            input,
            "installTapOnBus:bufferSize:format:block:",
            0,
            1024,
            format,
            tap,
        );
        s_void(engine, "prepare");
    }
    let mut nserr: Id = std::ptr::null();
    let ok = unsafe { s_bool_err(engine, "startAndReturnError:", &mut nserr) };
    if !ok {
        TAP_REQUEST.store(std::ptr::null_mut(), Ordering::SeqCst);
        let why = if nserr.is_null() {
            "the audio engine refused to start".to_string()
        } else {
            nsstring_to_string(unsafe { s_id(nserr, "localizedDescription") })
                .unwrap_or_else(|| "the audio engine refused to start".into())
        };
        fail(&format!("Microphone could not start: {why}"), true);
    }

    let task = unsafe { recognition_task(rec, request) };
    // The same first line the Swift helper sent: the stream is open and the
    // microphone is live, nothing heard yet. Starting the audio engine is also
    // what shows the microphone dialog on the first run — macOS asks for the
    // right the moment the input is used, no separate request needed.
    emit(
        &json!({"ok": true, "final": false, "text": "", "listening": true}),
        true,
    );

    let mut transcript = String::new();
    let mut last_emitted = String::new();
    let mut last_change = Instant::now();
    let mut heard = false;
    let mut end_sent: Option<Instant> = None;
    let mut failure: Option<String> = None;
    let mut finished = false;

    // The service bounds a session; the helper itself only carries a very
    // generous safety net. A silent microphone must not end the stream after
    // two minutes and drop the first word of the sentence that follows.
    while started.elapsed().as_secs_f64() < 3600.0 {
        run_loop(0.02);
        let (text, err, ended) = take_result();
        if let Some(e) = err {
            failure = Some(e);
            break;
        }
        if !text.is_empty() && text != last_emitted {
            last_emitted = text.clone();
            transcript = text;
            last_change = Instant::now();
            heard = true;
            let ms = (started.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
            emit(
                &json!({"ok": true, "final": false, "text": transcript, "ms": ms}),
                true,
            );
        }
        if ended {
            finished = true;
            break;
        }
        if heard && end_sent.is_none() && last_change.elapsed().as_secs_f64() > TURN_SILENCE_S {
            unsafe { s_void(request, "endAudio") };
            end_sent = Some(Instant::now());
        }
        if let Some(at) = end_sent
            && at.elapsed().as_secs_f64() > FINAL_GRACE_S
        {
            finished = true;
            break;
        }
    }

    TAP_REQUEST.store(std::ptr::null_mut(), Ordering::SeqCst);
    unsafe {
        s_void(engine, "stop");
        s_void_u64(input, "removeTapOnBus:", 0);
        s_void(request, "endAudio");
        if !task.is_null() {
            s_void(task, "cancel");
        }
    }
    if let Some(e) = failure {
        fail(&format!("Recognition failed: {e}"), true);
    }
    if !finished {
        fail("No result within 3600 s", true);
    }
    let ms = (started.elapsed().as_secs_f64() * 1000.0).round() / 10.0;
    emit(
        &json!({"ok": true, "final": true, "text": transcript, "ms": ms}),
        true,
    );
    std::process::exit(0);
}

#[cfg(target_os = "macos")]
fn nsstring_to_string(o: Id) -> Option<String> {
    if o.is_null() {
        return None;
    }
    let c = unsafe { s_id(o, "UTF8String") } as *const c_char;
    if c.is_null() {
        return None;
    }
    Some(unsafe { std::ffi::CStr::from_ptr(c).to_string_lossy().into_owned() })
}

#[cfg(target_os = "macos")]
fn main() {
    // Read so the Speech framework is linked in and its classes registered
    // before `SFSpeechRecognizer` is looked up by name.
    let _ = unsafe { ffi::SFSpeechErrorDomain };
    let _ = unsafe { ffi::AVMediaTypeAudio };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let streaming = args.iter().any(|a| a == "--stream");
    let fast_feed = args.iter().any(|a| a == "--fast");
    let value_after = |flag: &str| -> Option<String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    if args.iter().any(|a| a == "--ask") {
        // Call the class method. Without a block the dialog still appears; poll
        // the status until the human answers or the deadline expires.
        let cls = class("SFSpeechRecognizer");
        let block = unsafe { make_ask_block() };
        unsafe {
            let sel = sel("requestAuthorization:");
            let f: unsafe extern "C" fn(Id, Sel, Id) =
                std::mem::transmute(ffi::objc_msgSend as unsafe extern "C" fn());
            f(cls, sel, block);
        }
        let mut status = auth_status();
        let started = Instant::now();
        while status == 0 && started.elapsed().as_secs_f64() < 180.0 {
            run_loop(0.02);
            status = auth_status();
        }
        emit(
            &json!({"ok": status == 3, "authorization": status_name(status)}),
            false,
        );
        std::process::exit(if status == 3 { 0 } else { 1 });
    }

    let file = value_after("--file").unwrap_or_else(|| {
        if value_after("--locale").is_some() {
            String::new()
        } else {
            args.iter()
                .find(|a| !a.starts_with("--"))
                .cloned()
                .unwrap_or_default()
        }
    });
    let locale = value_after("--locale").unwrap_or_else(|| {
        if value_after("--file").is_some() {
            args.iter()
                .find(|a| !a.starts_with("--"))
                .cloned()
                .unwrap_or_else(|| "de-DE".into())
        } else {
            "de-DE".into()
        }
    });
    if args.is_empty() || (!streaming && file.is_empty()) {
        fail(
            "Usage: rustdive-speech --ask | FILE [LOCALE] | --file FILE --locale XX --stream",
            streaming,
        );
    }
    let status = ensure_speech_allowed();
    if status != 3 {
        fail(
            &format!("Speech recognition not allowed: {}", status_name(status)),
            streaming,
        );
    }
    let Some(rec) = recognizable(&locale) else {
        fail(&format!("No speech recognizer for {locale}"), streaming);
    };
    if !supports_on_device(rec) {
        fail(&format!("No on-device recognition for {locale}"), streaming);
    }
    if !file.is_empty() && !std::path::Path::new(&file).exists() {
        fail(&format!("File not found: {file}"), streaming);
    }
    let _ = fast_feed;
    if streaming && file.is_empty() {
        stream_microphone(&locale);
    }

    let nsurl = unsafe {
        let cls = class("NSURL");
        let s = nsstring(&file);
        s_id_id(cls, "fileURLWithPath:", s)
    };
    let request_cls = class("SFSpeechURLRecognitionRequest");
    let request = unsafe {
        let alloc = s_id(request_cls, "alloc");
        s_id_id(alloc, "initWithURL:", nsurl)
    };
    unsafe {
        s_void_bool(request, "setRequiresOnDeviceRecognition:", true);
        s_void_bool(request, "setShouldReportPartialResults:", streaming);
    }
    let task = unsafe { recognition_task(rec, request) };
    let started = Instant::now();
    let mut transcript = String::new();
    let mut failure: Option<String> = None;
    let mut finished = false;
    while !finished && started.elapsed().as_secs_f64() < 120.0 {
        run_loop(0.02);
        let (text, err, ended) = take_result();
        if !text.is_empty() {
            if let Some(e) = text.strip_prefix("ERR:") {
                failure = Some(e.to_string());
                break;
            }
            transcript = text;
        }
        if let Some(e) = err {
            failure = Some(e);
            break;
        }
        if ended {
            finished = true;
        }
    }
    let _ = task;
    if let Some(e) = failure {
        fail(&format!("Recognition failed: {e}"), streaming);
    }
    if !finished {
        fail("No result within 120 s", streaming);
    }
    if streaming {
        emit(
            &json!({"ok": true, "final": true, "text": transcript, "ms": 0.0}),
            true,
        );
        std::process::exit(0);
    }
    emit(
        &json!({"ok": true, "text": transcript, "locale": locale, "on_device": true, "ms": 0.0}),
        false,
    );
}

#[cfg(target_os = "macos")]
unsafe fn make_ask_block() -> Id {
    extern "C" fn invoke(_block: Id, _status: Id) {}
    unsafe { global_block(invoke as extern "C" fn(Id, Id) as *const c_void) }
}
