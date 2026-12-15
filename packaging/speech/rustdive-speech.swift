// rustdive-speech — Apple speech recognition, on device, as a program of its own.
//
// Why a program of its own and not a call from inside the service:
// `SFSpeechRecognizer` delivers its result through a delegate, and that needs
// a running run loop. Doing that inside a Rust service would mean pumping a
// foreign framework's run loop on our own thread — exactly the mixing that TCC
// queries like to hang on.
//
// Why inside the bundle at all: without `NSSpeechRecognitionUsageDescription`
// in the Info.plist macOS terminates the process on first access instead of
// showing a dialog. A loose program has no chance. That is why this program
// sits in `Contents/MacOS/` and is signed with the bundle; that way the
// permission the user granted for RustDive applies.
//
// Usage:
//   rustdive-speech --ask                 ask for the permission only
//   rustdive-speech FILE [LOCALE]         recognize one file, measure time
//
// Output is JSON on stdout so the caller does not have to guess.

import AVFoundation
import Foundation
import Speech

func emit(_ fields: [String: Any]) {
    let data = try? JSONSerialization.data(withJSONObject: fields, options: [.sortedKeys])
    if let data, let text = String(data: data, encoding: .utf8) {
        print(text)
    }
}

func fail(_ message: String) -> Never {
    emit(["ok": false, "error": message])
    exit(1)
}

/// Pumps the run loop until the condition holds or the deadline is up.
///
/// A semaphore would be shorter and exactly wrong: the permission query and the
/// recognition report on the main run loop. Whoever blocks the thread waits for
/// an answer that can no longer arrive.
func pump(until done: () -> Bool, seconds: TimeInterval) -> Bool {
    let deadline = Date().addingTimeInterval(seconds)
    while !done() {
        if Date() >= deadline { return false }
        RunLoop.current.run(mode: .default, before: Date().addingTimeInterval(0.02))
    }
    return true
}

func statusName(_ status: SFSpeechRecognizerAuthorizationStatus) -> String {
    switch status {
    case .authorized: return "authorized"
    case .denied: return "denied"
    case .restricted: return "restricted"
    case .notDetermined: return "notDetermined"
    @unknown default: return "unknown"
    }
}

let args = CommandLine.arguments.dropFirst()

if args.contains("--ask") {
    var status: SFSpeechRecognizerAuthorizationStatus = .notDetermined
    SFSpeechRecognizer.requestAuthorization { status = $0 }
    // The deadline is long because a human clicks here, not a function that
    // answers. Too short means: the dialog is still up, the program is gone,
    // and the user granted a permission nobody collects any more.
    _ = pump(until: { status != .notDetermined }, seconds: 180)
    emit(["ok": status == .authorized, "authorization": statusName(status)])
    exit(status == .authorized ? 0 : 1)
}

guard let file = args.first else {
    fail("Usage: rustdive-speech --ask | rustdive-speech FILE [LOCALE]")
}

let localeId = args.dropFirst().first ?? "de-DE"

// --------------------------------------------------------------- Permission
var authStatus: SFSpeechRecognizerAuthorizationStatus = .notDetermined
SFSpeechRecognizer.requestAuthorization { authStatus = $0 }
_ = pump(until: { authStatus != .notDetermined }, seconds: 180)
guard authStatus == .authorized else {
    fail("Speech recognition not allowed: \(statusName(authStatus))")
}

// --------------------------------------------------------------- Recognizer
guard let recognizer = SFSpeechRecognizer(locale: Locale(identifier: localeId)) else {
    fail("No speech recognizer for \(localeId)")
}
guard recognizer.supportsOnDeviceRecognition else {
    // This is the point where local ends and network begins. Better to stop
    // than to send quietly.
    fail("No on-device recognition for \(localeId)")
}

let url = URL(fileURLWithPath: file)
guard FileManager.default.fileExists(atPath: url.path) else {
    fail("File not found: \(file)")
}

var audioSeconds = 0.0
if let audio = try? AVAudioFile(forReading: url) {
    audioSeconds = Double(audio.length) / audio.processingFormat.sampleRate
}

let request = SFSpeechURLRecognitionRequest(url: url)
request.requiresOnDeviceRecognition = true
request.shouldReportPartialResults = false

var transcript: String?
var failure: String?
let started = Date()

let task = recognizer.recognitionTask(with: request) { result, error in
    if let error {
        failure = error.localizedDescription
        return
    }
    if let result, result.isFinal {
        transcript = result.bestTranscription.formattedString
    }
}

let finished = pump(until: { transcript != nil || failure != nil }, seconds: 120)
let elapsedMs = Date().timeIntervalSince(started) * 1000

if !finished {
    task.cancel()
    fail("No result within 120 s")
}
if let failure {
    fail("Recognition failed: \(failure)")
}

emit([
    "ok": true,
    "text": transcript ?? "",
    "locale": localeId,
    "on_device": true,
    "ms": (elapsedMs * 10).rounded() / 10,
    "audio_s": (audioSeconds * 1000).rounded() / 1000,
    // Real-time factor: below 1 means faster than the spoken word.
    "rtf": audioSeconds > 0 ? ((elapsedMs / 1000) / audioSeconds * 1000).rounded() / 1000 : 0,
])
