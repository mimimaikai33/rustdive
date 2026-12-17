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
static SPEECH_0: std::sync::Mutex<Option<SpeechState>> = std::sync::Mutex::new(None);
#[cfg(target_os = "macos")]
static SPEECH_1: std::sync::Mutex<Option<SpeechState>> = std::sync::Mutex::new(None);

#[cfg(target_os = "macos")]
fn speech_state_at(slot: usize) -> std::sync::MutexGuard<'static, Option<SpeechState>> {
    if slot == 0 {
        SPEECH_0.lock().unwrap_or_else(|e| e.into_inner())
    } else {
        SPEECH_1.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(target_os = "macos")]
fn take_result_at(slot: usize) -> (String, Option<String>, bool) {
    let mut guard = speech_state_at(slot);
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
fn take_result() -> (String, Option<String>, bool) {
    take_result_at(0)
}

#[cfg(target_os = "macos")]
unsafe fn recognition_task_at(rec: Id, request: Id, slot: usize) -> Id {
    let block = unsafe { make_block_slot(slot) };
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
#[allow(dead_code)]
unsafe fn recognition_task(rec: Id, request: Id) -> Id {
    unsafe { recognition_task_at(rec, request, 0) }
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
unsafe fn handle_result(slot: usize, result: Id, error: Id) {
    unsafe {
        let mut guard = speech_state_at(slot);
        let state = guard.get_or_insert_with(SpeechState::default);
        if !error.is_null() {
            let d = s_id(error, "localizedDescription");
            if let Some(s) = nsstring_to_string(d) {
                if std::env::var_os("RUSTDIVE_SPEECH_DEBUG").is_some() {
                    eprintln!("slot {slot} error: {s}");
                }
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

#[cfg(target_os = "macos")]
unsafe fn make_block_slot(slot: usize) -> Id {
    extern "C" fn invoke0(_block: Id, result: Id, error: Id) {
        unsafe { handle_result(0, result, error) };
    }
    extern "C" fn invoke1(_block: Id, result: Id, error: Id) {
        unsafe { handle_result(1, result, error) };
    }
    let f: extern "C" fn(Id, Id, Id) = if slot == 0 { invoke0 } else { invoke1 };
    unsafe { global_block(f as *const c_void) }
}

/// The request the audio tap appends buffers to. A global because the tap
/// block captures nothing, and the block ABI for a capture would need a
/// descriptor and a copy helper.
#[cfg(target_os = "macos")]
static TAP_REQUEST_0: std::sync::atomic::AtomicPtr<c_void> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
#[cfg(target_os = "macos")]
static TAP_REQUEST_1: std::sync::atomic::AtomicPtr<c_void> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

#[cfg(target_os = "macos")]
unsafe fn make_tap_block() -> Id {
    use std::sync::atomic::Ordering;
    extern "C" fn invoke(_block: Id, buffer: Id, _when: Id) {
        if buffer.is_null() {
            return;
        }
        for req in [
            TAP_REQUEST_0.load(Ordering::SeqCst),
            TAP_REQUEST_1.load(Ordering::SeqCst),
        ] {
            if !req.is_null() {
                unsafe { s_void_id(req, "appendAudioPCMBuffer:", buffer) };
            }
        }
    }
    unsafe { global_block(invoke as extern "C" fn(Id, Id, Id) as *const c_void) }
}

/// How long partial results may stay unchanged before the sentence counts as
/// finished and the request is closed with `endAudio`.
#[cfg(target_os = "macos")]
const TURN_SILENCE_S: f64 = 1.2;
/// After `endAudio`, how long the recognizer gets to send its final result
/// before the last partial is taken as the sentence.
#[cfg(target_os = "macos")]
const FINAL_GRACE_S: f64 = 2.5;

/// Two locales, two helper processes, one stream.
///
/// Running two recognition tasks inside one process lost one language at
/// random: the framework failed the German task with "No speech detected"
/// while the English one worked, or the other way round. Two separate helper
/// processes — each with one locale and one recognizer — both deliver text on
/// the same microphone, and this process merges their lines with the same
/// leader rule the single process used.
#[cfg(target_os = "macos")]
fn stream_dual(locales: &[&str]) -> ! {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let started = Instant::now();
    let debug = std::env::var_os("RUSTDIVE_SPEECH_DEBUG").is_some();
    let Ok(exe) = std::env::current_exe() else {
        fail("own binary cannot be located", true);
    };
    let (tx, rx) = mpsc::channel::<(usize, String)>();
    let mut children = Vec::new();
    for (slot, loc) in locales.iter().enumerate() {
        let spawned = Command::new(&exe)
            .arg("--locale")
            .arg(loc)
            .arg("--stream")
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn();
        let Ok(mut child) = spawned else {
            fail("speech helper could not start", true);
        };
        let Some(stdout) = child.stdout.take() else {
            fail("speech helper stdout not readable", true);
        };
        let txc = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if txc.send((slot, line)).is_err() {
                    break;
                }
            }
        });
        children.push(child);
    }
    drop(tx);

    let n = locales.len();
    let mut texts = vec![String::new(); n];
    let mut finals: Vec<Option<String>> = vec![None; n];
    let mut failed = vec![false; n];
    let mut closed = vec![false; n];
    let mut ready_sent = false;
    let mut leader = 0usize;
    let mut last_emitted = String::new();
    let mut text_seen_at: Option<Instant> = None;
    let mut final_at: Option<Instant> = None;

    loop {
        match rx.recv_timeout(Duration::from_millis(40)) {
            Ok((slot, line)) => {
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if v.get("ok").and_then(Value::as_bool) == Some(false) {
                    if v.get("final").and_then(Value::as_bool) == Some(true) {
                        failed[slot] = true;
                        closed[slot] = true;
                        if debug {
                            eprintln!(
                                "slot {slot} {} failed: {}",
                                locales[slot],
                                v.get("error").and_then(Value::as_str).unwrap_or("")
                            );
                        }
                    }
                    continue;
                }
                if v.get("listening").and_then(Value::as_bool) == Some(true) {
                    if !ready_sent {
                        ready_sent = true;
                        emit(
                            &json!({"ok": true, "final": false, "text": "", "listening": true}),
                            true,
                        );
                    }
                    continue;
                }
                let text = v
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if v.get("final").and_then(Value::as_bool) == Some(true) {
                    if !text.is_empty() {
                        texts[slot] = text.clone();
                    }
                    finals[slot] = Some(text);
                    closed[slot] = true;
                    if final_at.is_none() {
                        final_at = Some(Instant::now());
                    }
                    if debug {
                        eprintln!("slot {slot} {} final: {}", locales[slot], texts[slot]);
                    }
                } else if !text.is_empty() && text != texts[slot] {
                    texts[slot] = text;
                    if text_seen_at.is_none() {
                        text_seen_at = Some(Instant::now());
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        leader = pick_leader(locales, &texts, leader);
        let cur = texts[leader].clone();
        let waiting_for_other = n > 1
            && (0..n).any(|i| i != leader && texts[i].is_empty() && !closed[i])
            && text_seen_at.is_some_and(|t| t.elapsed() < Duration::from_millis(250));
        if !cur.is_empty() && cur != last_emitted && !waiting_for_other && final_at.is_none() {
            last_emitted = cur.clone();
            let ms = (started.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
            emit(
                &json!({"ok": true, "final": false, "text": cur, "ms": ms, "locale": locales[leader]}),
                true,
            );
        }
        let all_closed = (0..n).all(|i| closed[i]);
        let grace_over = final_at.is_some_and(|t| t.elapsed() >= Duration::from_millis(1200));
        if all_closed || grace_over || started.elapsed().as_secs_f64() > 3600.0 {
            break;
        }
    }

    for c in &mut children {
        let _ = c.kill();
        let _ = c.wait();
    }
    if (0..n).all(|i| failed[i]) {
        fail("Recognition failed", true);
    }
    let final_texts: Vec<String> = (0..n)
        .map(|i| {
            finals[i]
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| texts[i].clone())
        })
        .collect();
    leader = pick_leader(locales, &final_texts, leader);
    let text = final_texts.get(leader).cloned().unwrap_or_default();
    let ms = (started.elapsed().as_secs_f64() * 1000.0).round() / 10.0;
    emit(
        &json!({"ok": true, "final": true, "text": text, "ms": ms, "locale": locales[leader]}),
        true,
    );
    std::process::exit(0);
}

/// Live recognition from the microphone, one utterance.
///
/// The audio engine's input node feeds one `SFSpeechAudioBufferRecognitionRequest`
/// per locale buffer by buffer; partial results are printed as they arrive, and
/// the sentence ends after `TURN_SILENCE_S` without a new partial or when the
/// recognizers close the requests themselves. With two locales (e.g.
/// `de-DE,en-US`) both listen to the same audio and the transcript with the
/// stronger fit in its own language leads. The last line always carries
/// `"final": true`, so the service never waits for a line that will not come.
#[cfg(target_os = "macos")]
fn stream_microphone(locale_arg: &str) -> ! {
    use std::sync::atomic::Ordering;
    let started = Instant::now();
    let mut locales: Vec<&str> = locale_arg
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(2)
        .collect();
    if locales.is_empty() {
        locales.push(locale_arg);
    }
    let n = locales.len();
    if n > 1 {
        stream_dual(&locales);
    }

    let request_cls = class("SFSpeechAudioBufferRecognitionRequest");
    let mut recs: Vec<Id> = Vec::new();
    let mut requests: Vec<Id> = Vec::new();
    for loc in &locales {
        let Some(rec) = recognizable(loc) else {
            fail(&format!("No speech recognizer for {loc}"), true);
        };
        if !supports_on_device(rec) {
            fail(&format!("No on-device recognition for {loc}"), true);
        }
        let alloc = unsafe { s_id(request_cls, "alloc") };
        let request = unsafe { s_id(alloc, "init") };
        if request.is_null() {
            fail("Speech request could not be created", true);
        }
        unsafe {
            s_void_bool(request, "setShouldReportPartialResults:", true);
            s_void_bool(request, "setRequiresOnDeviceRecognition:", true);
        }
        recs.push(rec);
        requests.push(request);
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

    TAP_REQUEST_0.store(requests[0] as *mut c_void, Ordering::SeqCst);
    if n == 2 {
        TAP_REQUEST_1.store(requests[1] as *mut c_void, Ordering::SeqCst);
    }
    let clear_taps = || {
        TAP_REQUEST_0.store(std::ptr::null_mut(), Ordering::SeqCst);
        TAP_REQUEST_1.store(std::ptr::null_mut(), Ordering::SeqCst);
    };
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
        clear_taps();
        let why = if nserr.is_null() {
            "the audio engine refused to start".to_string()
        } else {
            nsstring_to_string(unsafe { s_id(nserr, "localizedDescription") })
                .unwrap_or_else(|| "the audio engine refused to start".into())
        };
        fail(&format!("Microphone could not start: {why}"), true);
    }

    let mut tasks: Vec<Id> = Vec::new();
    for (i, req) in requests.iter().enumerate() {
        tasks.push(unsafe { recognition_task_at(recs[i], *req, i) });
        if std::env::var_os("RUSTDIVE_SPEECH_DEBUG").is_some() {
            eprintln!(
                "slot {i} {}: recognizer={} on_device={}",
                locales[i],
                !recs[i].is_null(),
                supports_on_device(recs[i])
            );
        }
    }
    // The same first line the Swift helper sent: the stream is open and the
    // microphone is live, nothing heard yet. Starting the audio engine is also
    // what shows the microphone dialog on the first run — macOS asks for the
    // right the moment the input is used, no separate request needed.
    emit(
        &json!({"ok": true, "final": false, "text": "", "listening": true}),
        true,
    );

    struct Run {
        text: String,
        heard: bool,
        ended: bool,
        failed: bool,
    }
    let mut runs: Vec<Run> = (0..n)
        .map(|_| Run {
            text: String::new(),
            heard: false,
            ended: false,
            failed: false,
        })
        .collect();
    let mut end_sent: Option<Instant> = None;
    let mut last_emitted = String::new();
    let mut change_at = Instant::now();
    let mut text_seen_at: Option<Instant> = None;
    let mut leader = 0usize;
    let mut failure: Option<String> = None;
    let mut finished = false;

    // The service bounds a session; the helper itself only carries a very
    // generous safety net. A silent microphone must not end the stream after
    // two minutes and drop the first word of the sentence that follows.
    while started.elapsed().as_secs_f64() < 3600.0 {
        run_loop(0.02);
        let mut changed = false;
        for (i, run) in runs.iter_mut().enumerate() {
            let (text, err, ended) = take_result_at(i);
            if let Some(e) = err {
                run.failed = true;
                run.ended = true;
                failure = Some(e);
            }
            if !text.is_empty() && text != run.text {
                if std::env::var_os("RUSTDIVE_SPEECH_DEBUG").is_some() {
                    eprintln!("slot {i} {}: {text}", locales[i]);
                }
                run.text = text;
                run.heard = true;
                changed = true;
            }
            if ended {
                run.ended = true;
            }
        }
        if changed {
            change_at = Instant::now();
            if text_seen_at.is_none() {
                text_seen_at = Some(Instant::now());
            }
        }
        if runs.iter().all(|r| r.failed) {
            break;
        }
        let texts: Vec<String> = runs.iter().map(|r| r.text.clone()).collect();
        leader = pick_leader(&locales, &texts, leader);
        let cur = texts[leader].clone();
        // With two recognizers the first words often come from the wrong
        // locale ("prüfe" heard as "Play…"). Wait up to 250 ms for the other
        // slot to answer before the first partial goes out; after that the
        // recognizer that heard nothing simply has no opinion.
        let waiting_for_other = n > 1
            && runs.iter().filter(|r| !r.failed).any(|r| r.text.is_empty())
            && text_seen_at.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(250));
        if !cur.is_empty() && cur != last_emitted && !waiting_for_other {
            last_emitted = cur.clone();
            change_at = Instant::now();
            let ms = (started.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
            emit(
                &json!({"ok": true, "final": false, "text": cur, "ms": ms, "locale": locales[leader]}),
                true,
            );
        }
        let alive: Vec<&Run> = runs.iter().filter(|r| !r.failed).collect();
        if !alive.is_empty() && alive.iter().all(|r| r.ended) {
            finished = true;
            break;
        }
        let heard = runs.iter().any(|r| r.heard);
        if heard && end_sent.is_none() && change_at.elapsed().as_secs_f64() > TURN_SILENCE_S {
            for req in &requests {
                unsafe { s_void(*req, "endAudio") };
            }
            end_sent = Some(Instant::now());
        }
        if let Some(at) = end_sent
            && at.elapsed().as_secs_f64() > FINAL_GRACE_S
        {
            finished = true;
            break;
        }
    }

    clear_taps();
    unsafe {
        s_void(engine, "stop");
        s_void_u64(input, "removeTapOnBus:", 0);
        for req in &requests {
            s_void(*req, "endAudio");
        }
        for task in &tasks {
            if !task.is_null() {
                s_void(*task, "cancel");
            }
        }
    }
    if runs.iter().all(|r| r.failed) {
        let e = failure.unwrap_or_else(|| "recognition failed".into());
        fail(&format!("Recognition failed: {e}"), true);
    }
    if !finished {
        fail("No result within 3600 s", true);
    }
    let texts: Vec<String> = runs.iter().map(|r| r.text.clone()).collect();
    leader = pick_leader(&locales, &texts, leader);
    let text = if texts[leader].is_empty() {
        texts
            .iter()
            .find(|t| !t.is_empty())
            .cloned()
            .unwrap_or_default()
    } else {
        texts[leader].clone()
    };
    let ms = (started.elapsed().as_secs_f64() * 1000.0).round() / 10.0;
    emit(
        &json!({"ok": true, "final": true, "text": text, "ms": ms, "locale": locales[leader]}),
        true,
    );
    std::process::exit(0);
}

/// How strongly a text looks like the language of its locale.
///
/// Plain word cues: the recognizers transcribe the same speech in their own
/// locale, and the one whose transcript reads like its own language wins.
#[cfg(target_os = "macos")]
fn fit(locale: &str, text: &str) -> i32 {
    let loc = locale.to_ascii_lowercase();
    let low = text.to_lowercase();
    let words: Vec<String> = low
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    const DE: &[&str] = &[
        "ich",
        "du",
        "bitte",
        "mach",
        "mache",
        "prüfe",
        "pruefe",
        "prüf",
        "pruef",
        "öffne",
        "oeffne",
        "schließe",
        "schliesse",
        "zeige",
        "zeig",
        "lies",
        "schreibe",
        "erstelle",
        "entwirf",
        "sende",
        "antworte",
        "was",
        "wie",
        "wo",
        "wann",
        "warum",
        "wer",
        "welche",
        "welcher",
        "welches",
        "welchen",
        "den",
        "dem",
        "der",
        "die",
        "das",
        "ein",
        "eine",
        "einen",
        "einem",
        "mein",
        "meine",
        "meinen",
        "meinem",
        "dein",
        "deine",
        "deinen",
        "nicht",
        "und",
        "oder",
        "mit",
        "für",
        "fuer",
        "auf",
        "aus",
        "im",
        "am",
        "ist",
        "sind",
        "kannst",
        "kann",
        "mal",
        "jetzt",
        "noch",
        "schon",
        "auch",
        "danke",
        "ja",
        "nein",
        "weiter",
        "zurück",
        "zurueck",
        "fenster",
        "notiz",
        "notizen",
        "rechner",
        "mail",
        "mails",
        "e-mails",
        "emails",
        "email",
        "nachrichten",
        "klick",
        "drücke",
        "druecke",
        "tippe",
        "suche",
        "finde",
        "stelle",
        "stell",
        "beende",
        "starte",
        "öffnen",
        "schließen",
        "schliessen",
        "nach",
        "seite",
        "seitenleiste",
        "neuen",
        "neue",
        "neues",
        "dann",
        "danach",
        "mir",
        "mich",
        "dir",
        "dich",
        "zu",
        "schau",
        "guck",
        "überblick",
        "ueberblick",
        "antwort",
        "schicken",
        "geh",
        "google",
    ];
    const EN: &[&str] = &[
        "i",
        "you",
        "please",
        "open",
        "close",
        "show",
        "tell",
        "read",
        "write",
        "draft",
        "send",
        "reply",
        "answer",
        "the",
        "a",
        "an",
        "to",
        "of",
        "in",
        "on",
        "for",
        "with",
        "and",
        "or",
        "not",
        "is",
        "are",
        "was",
        "how",
        "what",
        "where",
        "when",
        "why",
        "who",
        "which",
        "can",
        "could",
        "would",
        "do",
        "does",
        "make",
        "click",
        "press",
        "type",
        "search",
        "find",
        "set",
        "quit",
        "start",
        "launch",
        "create",
        "new",
        "note",
        "notes",
        "mail",
        "mails",
        "email",
        "emails",
        "window",
        "page",
        "sidebar",
        "this",
        "that",
        "it",
        "my",
        "me",
        "yes",
        "no",
        "okay",
        "ok",
        "thanks",
        "thank",
        "then",
        "after",
        "again",
        "down",
        "up",
        "left",
        "right",
        "side",
        "play",
        "check",
        "safari",
        "calculator",
        "lunch",
        "tomorrow",
        "am",
        "at",
        "free",
    ];
    let is_en = loc.starts_with("en");
    let padded = format!(" {} ", low.split_whitespace().collect::<Vec<_>>().join(" "));
    let phrase_hits = |phrases: &[(&str, i32)]| -> i32 {
        phrases
            .iter()
            .filter(|(p, _)| padded.contains(&format!(" {p} ")))
            .map(|(_, n)| *n)
            .sum::<i32>()
    };
    const DE_PHRASES: &[(&str, i32)] = &[
        ("suche nach", 2),
        ("suche bei", 2),
        ("geh auf", 2),
        ("geh zu", 2),
        ("gehe auf", 2),
        ("gehe zu", 2),
        ("öffne den", 2),
        ("öffne die", 2),
        ("öffne das", 2),
        ("öffne einen", 2),
        ("nach den", 1),
        ("nach dem", 1),
        ("nach der", 1),
        ("mach die", 1),
        ("mach das", 1),
        ("die seite", 1),
        ("und dann", 1),
        ("dann mach", 1),
    ];
    const EN_PHRASES: &[(&str, i32)] = &[
        ("look up", 2),
        ("search for", 2),
        ("go on", 1),
        ("go to", 1),
        ("open the", 2),
        ("open a", 1),
        ("check my", 1),
        ("and then", 1),
        ("new tab", 1),
    ];
    if loc.starts_with("de") {
        let mut score = words.iter().filter(|w| DE.contains(&w.as_str())).count() as i32;
        score += phrase_hits(DE_PHRASES);
        if low.chars().any(|c| matches!(c, 'ä' | 'ö' | 'ü' | 'ß')) {
            score += 2;
        }
        score
    } else if is_en {
        words.iter().filter(|w| EN.contains(&w.as_str())).count() as i32 + phrase_hits(EN_PHRASES)
    } else {
        0
    }
}

/// Which locale's transcript leads: the one whose text fits its own locale
/// better; a tie keeps the previous leader when it has text.
#[cfg(target_os = "macos")]
fn pick_leader(locales: &[&str], texts: &[String], prev: usize) -> usize {
    let n = locales.len().min(texts.len());
    if n <= 1 {
        return 0;
    }
    let scores: Vec<Option<i32>> = (0..n)
        .map(|i| {
            if texts[i].trim().is_empty() {
                None
            } else {
                Some(fit(locales[i], &texts[i]))
            }
        })
        .collect();
    let nonempty: Vec<usize> = (0..n).filter(|i| scores[*i].is_some()).collect();
    if nonempty.len() == 1 {
        return nonempty[0];
    }
    if nonempty.is_empty() {
        return prev.min(n - 1);
    }
    let mut best = prev.min(n - 1);
    if scores[best].is_none() {
        best = nonempty[0];
    }
    for i in nonempty {
        if i == best {
            continue;
        }
        let a = scores[best].unwrap_or(0);
        let b = scores[i].unwrap_or(0);
        if b > a {
            best = i;
        }
    }
    best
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

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn the_leader_is_the_transcript_that_fits_its_own_language() {
        let locales = ["de-DE", "en-US"];
        let de = vec!["Öffne den Kalender".to_string(), String::new()];
        assert_eq!(pick_leader(&locales, &de, 0), 0);
        let en = vec![
            "Ohne den Kalender".to_string(),
            "open the calendar".to_string(),
        ];
        assert_eq!(pick_leader(&locales, &en, 0), 1);
        let both_empty = vec![String::new(), String::new()];
        assert_eq!(pick_leader(&locales, &both_empty, 1), 1);
        let single = ["de-DE"];
        assert_eq!(pick_leader(&single, &["was".to_string()], 0), 0);
    }

    #[test]
    fn a_german_search_sentence_beats_the_english_transcript() {
        let locales = ["de-DE", "en-US"];
        let texts = vec![
            "Suche nach den neuesten News in".to_string(),
            "Look up the nice news in Google".to_string(),
        ];
        assert_eq!(pick_leader(&locales, &texts, 1), 0);
    }

    #[test]
    fn german_cues_beat_english_cues_on_german_speech() {
        let g = fit("de-DE", "Bitte öffne die Notizen");
        let e = fit("en-US", "Bitte öffne die Notizen");
        assert!(g > e, "de={g} en={e}");
        let en = fit("en-US", "please open the notes");
        let de = fit("de-DE", "please open the notes");
        assert!(en > de, "en={en} de={de}");
    }
}
