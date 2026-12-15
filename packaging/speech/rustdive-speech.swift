// rustdive-speech — Apple-Spracherkennung, lokal, als eigenes Programm.
//
// Warum ein eigenes Programm und nicht ein Aufruf aus dem Dienst heraus:
// `SFSpeechRecognizer` liefert sein Ergebnis über einen Delegate, und der
// braucht einen laufenden Run-Loop. In einen Rust-Dienst hinein hiesse das,
// den Run-Loop eines fremden Frameworks im eigenen Thread zu pumpen — genau
// die Vermischung, an der TCC-Abfragen gern haengenbleiben.
//
// Warum ueberhaupt im Bundle: ohne `NSSpeechRecognitionUsageDescription` in
// der Info.plist beendet macOS den Prozess beim ersten Zugriff, statt einen
// Dialog zu zeigen. Ein loses Programm hat keine Chance. Deshalb liegt dieses
// Programm in `Contents/MacOS/` und wird mit dem Bundle signiert; damit gilt
// die Freigabe, die der Nutzer fuer RustDive erteilt hat.
//
// Aufruf:
//   rustdive-speech --ask                 nur die Freigabe erfragen
//   rustdive-speech DATEI [SPRACHE]       eine Datei erkennen, Zeit messen
//
// Ausgabe ist JSON auf stdout, damit der Aufrufer nicht raten muss.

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

/// Pumpt den Run-Loop, bis die Bedingung erfuellt ist oder die Frist um ist.
///
/// Ein Semaphor waere kuerzer und genau falsch: die Freigabeabfrage und die
/// Erkennung melden sich auf dem Haupt-Run-Loop. Wer den Thread blockiert,
/// wartet auf eine Antwort, die nicht mehr ankommen kann.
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
    // Die Frist ist lang, weil hier ein Mensch klickt und nicht eine Funktion
    // antwortet. Zu kurz heisst: der Dialog steht noch, das Programm ist weg,
    // und der Nutzer hat eine Freigabe erteilt, die niemand mehr abholt.
    _ = pump(until: { status != .notDetermined }, seconds: 180)
    emit(["ok": status == .authorized, "authorization": statusName(status)])
    exit(status == .authorized ? 0 : 1)
}

guard let file = args.first else {
    fail("Aufruf: rustdive-speech --ask | rustdive-speech DATEI [SPRACHE]")
}

let localeId = args.dropFirst().first ?? "de-DE"

// ---------------------------------------------------------------- Freigabe
var authStatus: SFSpeechRecognizerAuthorizationStatus = .notDetermined
SFSpeechRecognizer.requestAuthorization { authStatus = $0 }
_ = pump(until: { authStatus != .notDetermined }, seconds: 180)
guard authStatus == .authorized else {
    fail("Spracherkennung nicht erlaubt: \(statusName(authStatus))")
}

// ---------------------------------------------------------------- Erkenner
guard let recognizer = SFSpeechRecognizer(locale: Locale(identifier: localeId)) else {
    fail("Keine Spracherkennung fuer \(localeId)")
}
guard recognizer.supportsOnDeviceRecognition else {
    // Das ist der Punkt, an dem lokal endet und Netz anfaengt. Lieber
    // abbrechen als still senden.
    fail("Fuer \(localeId) gibt es keine lokale Erkennung")
}

let url = URL(fileURLWithPath: file)
guard FileManager.default.fileExists(atPath: url.path) else {
    fail("Datei nicht gefunden: \(file)")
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
    fail("Kein Ergebnis innerhalb von 120 s")
}
if let failure {
    fail("Erkennung fehlgeschlagen: \(failure)")
}

emit([
    "ok": true,
    "text": transcript ?? "",
    "locale": localeId,
    "on_device": true,
    "ms": (elapsedMs * 10).rounded() / 10,
    "audio_s": (audioSeconds * 1000).rounded() / 1000,
    // Echtzeitfaktor: kleiner als 1 heisst schneller als das gesprochene Wort.
    "rtf": audioSeconds > 0 ? ((elapsedMs / 1000) / audioSeconds * 1000).rounded() / 1000 : 0,
])
