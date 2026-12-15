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

/// One JSON object per line, written at once.
///
/// `print` goes through a buffered stream. For the streaming mode that would
/// collect the partial results and hand them over at the end — a stream that
/// arrives in one piece measures nothing.
func emitFlushed(_ fields: [String: Any]) {
    let data = try? JSONSerialization.data(withJSONObject: fields, options: [.sortedKeys])
    guard let data else { return }
    var line = data
    line.append(0x0A)
    FileHandle.standardOutput.write(line)
}

/// Set while a stream runs: from then on every line has to leave the process at
/// once. `print` buffers, so a failure written through it would arrive after the
/// partial results it belongs to — or not at all when the process exits first.
var streamingMode = false

func fail(_ message: String) -> Never {
    if streamingMode {
        emitFlushed(["ok": false, "error": message])
    } else {
        emit(["ok": false, "error": message])
    }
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

let streaming = args.contains("--stream")
let fastFeed = args.contains("--fast")
let positional = args.filter { !$0.hasPrefix("--") }
streamingMode = streaming

/// The value that follows a flag, when the flag was given at all.
func value(after flag: String) -> String? {
    guard let i = args.firstIndex(of: flag) else { return nil }
    let next = args.index(after: i)
    guard next < args.endIndex else { return nil }
    return args[next]
}

guard streaming || positional.first != nil else {
    fail("Usage: rustdive-speech --ask | rustdive-speech FILE [LOCALE] | rustdive-speech [--file FILE] [--locale XX] --stream")
}

// A locale is not a file name. Read from the first positional it was, and the
// microphone path — which has no file at all — handed its locale over as one and
// died on "File not found: de-DE" before the engine was ever touched. The flags
// are unambiguous; the positional form stays for the file call.
let file: String = {
    if let given = value(after: "--file") { return given }
    // With a `--locale` in the arguments the first positional is its value, not a
    // file: the microphone path passes no file and must not invent one.
    if value(after: "--locale") != nil { return "" }
    return positional.first ?? ""
}()
let localeId: String = {
    if let given = value(after: "--locale") { return given }
    if value(after: "--file") != nil { return positional.first ?? "de-DE" }
    return positional.dropFirst().first ?? "de-DE"
}()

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

if !file.isEmpty, !FileManager.default.fileExists(atPath: file) {
    fail("File not found: \(file)")
}

var audioSeconds = 0.0
if let audio = try? AVAudioFile(forReading: URL(fileURLWithPath: file)) {
    audioSeconds = Double(audio.length) / audio.processingFormat.sampleRate
}

// --------------------------------------------------------------- Streaming
//
// Apple's answer to "act while the user is still speaking": partial results as
// they arrive, one JSON line each, so the caller can decide and act before the
// sentence is finished. The same code feeds the microphone and an audio file —
// the file path is what makes this measurable without a human talking.
if streaming {
    let request = SFSpeechAudioBufferRecognitionRequest()
    request.requiresOnDeviceRecognition = true
    request.shouldReportPartialResults = true
    if #available(macOS 13.0, *) {
        request.taskHint = .dictation
    }

    let started = Date()
    var finished = false
    var failure: String?
    var lastText = ""
    var firstMs = -1.0
    // When the transcript last changed. Someone who stops talking produces no
    // more partial results, and an audio-buffer request only ends on `endAudio()`
    // — without this the microphone records until its deadline instead of until
    // the sentence is over.
    var lastChange = started

    let task = recognizer.recognitionTask(with: request) { result, error in
        // Nothing after the end. A late partial used to be written behind the
        // final line, into a socket the caller had already closed.
        if finished { return }
        if let error {
            failure = error.localizedDescription
            finished = true
            return
        }
        guard let result else { return }
        let text = result.bestTranscription.formattedString
        let ms = Date().timeIntervalSince(started) * 1000
        if result.isFinal {
            finished = true
            emitFlushed([
                "ok": true, "final": true, "text": text,
                "ms": (ms * 10).rounded() / 10,
            ])
            return
        }
        guard text != lastText else { return }
        lastText = text
        lastChange = Date()
        if firstMs < 0 { firstMs = ms }
        emitFlushed([
            "ok": true, "final": false, "text": text,
            "first_ms": (firstMs * 10).rounded() / 10,
            "ms": (ms * 10).rounded() / 10,
        ])
    }

    if !file.isEmpty {
        // A lead-in before the first buffer — and only here. The recognizer drops
        // what arrives while it is still attaching, and a file starts speaking at
        // t=0: measured on "Öffne Notizen und schreibe einen neuen Text", without
        // this the final transcript began with "Notizen" and the verb was gone. A
        // person who speaks after the microphone is open never hits that, and
        // paying 400 ms there would throw away the first thing they say.
        _ = RunLoop.current.run(mode: .default, before: Date().addingTimeInterval(0.4))

        guard let audio = try? AVAudioFile(forReading: URL(fileURLWithPath: file)) else {
            fail("File not readable: \(file)")
        }
        let chunk: AVAudioFrameCount = 1024
        guard let buffer = AVAudioPCMBuffer(pcmFormat: audio.processingFormat, frameCapacity: chunk)
        else {
            fail("Buffer cannot be allocated")
        }
        // Fed at the speed of speech, not at disk speed: a burst measures the
        // disk. `RunLoop.run` in between is what lets the delegate deliver.
        let chunkSeconds = Double(chunk) / audio.processingFormat.sampleRate
        while audio.framePosition < audio.length && !finished {
            do { try audio.read(into: buffer, frameCount: chunk) } catch { break }
            if buffer.frameLength == 0 { break }
            request.append(buffer)
            // Wait until this chunk would have been spoken. `RunLoop.run(before:)`
            // alone returns as soon as any source fires — and every partial result
            // is such a source, so the file was fed faster than real time while
            // claiming the opposite. `--fast` is the deliberate exception: it fills
            // the whole file at once to answer whether the onset loss comes from
            // attaching or from the streaming API itself.
            let next = Date().addingTimeInterval(fastFeed ? 0 : chunkSeconds)
            while !fastFeed && Date() < next && !finished {
                _ = RunLoop.current.run(mode: .default, before: next)
            }
        }
        request.endAudio()
    } else {
        let engine = AVAudioEngine()
        let input = engine.inputNode
        let format = input.outputFormat(forBus: 0)
        // Both zero cases mean a missing or refused input. `installTap` with a
        // zero-channel format is an Objective-C exception this process cannot
        // catch: the crash nobody can read, instead of a sentence.
        guard format.sampleRate > 0, format.channelCount > 0 else {
            fail("No microphone input available")
        }
        input.installTap(onBus: 0, bufferSize: 1024, format: format) { buffer, _ in
            request.append(buffer)
        }
        engine.prepare()
        do { try engine.start() } catch {
            input.removeTap(onBus: 0)
            fail("Microphone cannot start: \(error.localizedDescription)")
        }
        emitFlushed(["ok": true, "final": false, "text": "", "listening": true])

        // Recording ends with the sentence: 1.5 s without a new partial, and only
        // after something was heard. Silence before the first word is not an end —
        // whoever starts the command and then thinks is not finished.
        while !finished && failure == nil {
            let now = Date()
            if !lastText.isEmpty, now.timeIntervalSince(lastChange) > 1.5 { break }
            if now.timeIntervalSince(started) > 120 { break }
            _ = RunLoop.current.run(mode: .default, before: now.addingTimeInterval(0.1))
        }
        engine.stop()
        input.removeTap(onBus: 0)
        request.endAudio()
    }

    _ = pump(until: { finished || failure != nil }, seconds: 30)

    if let failure { fail("Recognition failed: \(failure)") }
    if !finished {
        emitFlushed(["ok": false, "final": true, "error": "no result within the deadline"])
        exit(1)
    }
    task.cancel()
    exit(0)
}

let request = SFSpeechURLRecognitionRequest(url: URL(fileURLWithPath: file))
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
