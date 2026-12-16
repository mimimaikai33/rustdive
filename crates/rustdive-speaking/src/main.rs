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
        pub fn NSDefaultRunLoopMode() -> Id;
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
    let mode = unsafe { NSDefaultRunLoopMode() };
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

#[cfg(target_os = "macos")]
unsafe fn make_block() -> Id {
    #[repr(C)]
    struct Block {
        isa: Id,
        flags: i32,
        reserved: i32,
        invoke: extern "C" fn(Id, Id, Id),
        descriptor: Id,
    }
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
    let global = class("NSGlobalBlock");
    let block = Box::leak(Box::new(Block {
        isa: global,
        flags: 0,
        reserved: 0,
        invoke,
        descriptor: std::ptr::null(),
    }));
    block as *const Block as Id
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
    let status = auth_status();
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
        fail(
            "Streaming microphone recognition is not available in this Rust helper; use an audio file with --file",
            true,
        );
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
    #[repr(C)]
    struct Block {
        isa: Id,
        flags: i32,
        reserved: i32,
        invoke: extern "C" fn(Id, Id),
        descriptor: Id,
    }
    extern "C" fn invoke(_block: Id, _status: Id) {}
    let global = class("NSGlobalBlock");
    let block = Box::leak(Box::new(Block {
        isa: global,
        flags: 0,
        reserved: 0,
        invoke,
        descriptor: std::ptr::null(),
    }));
    block as *const Block as Id
}
