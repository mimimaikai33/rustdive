// Text lines with boxes from one image, via the macOS Vision framework.
//
// No model, no network, no account: VNRecognizeTextRequest is part of the
// system. This is the OCR half of the pixel path, measured against a
// multimodal embedder in docs/measurements/models.md.
//
//   swiftc -O bench/ocr_lines.swift -o /tmp/ocr_lines
//   /tmp/ocr_lines shot.png            # accurate
//   /tmp/ocr_lines shot.png --fast     # fast
//
// Prints one JSON object: the milliseconds the request took, the pixel size,
// and every line with its normalized box (origin bottom left, as Vision
// reports it) and its confidence.

import Foundation
import Vision
import AppKit

let args = CommandLine.arguments
guard args.count > 1, let img = NSImage(contentsOfFile: args[1]),
      let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil) else {
    FileHandle.standardError.write("cannot read image\n".data(using: .utf8)!)
    exit(2)
}

let fast = args.contains("--fast")
let req = VNRecognizeTextRequest()
req.recognitionLevel = fast ? .fast : .accurate
// Correction guesses words from a dictionary. A UI label is not a word in a
// sentence, so it stays off.
req.usesLanguageCorrection = false

let t0 = Date()
do {
    try VNImageRequestHandler(cgImage: cg, options: [:]).perform([req])
} catch {
    FileHandle.standardError.write("vision failed: \(error)\n".data(using: .utf8)!)
    exit(3)
}
let ms = Date().timeIntervalSince(t0) * 1000.0

var lines: [[String: Any]] = []
for obs in (req.results ?? []) {
    guard let c = obs.topCandidates(1).first else { continue }
    let b = obs.boundingBox
    lines.append([
        "text": c.string,
        "conf": c.confidence,
        "x": b.origin.x, "y": b.origin.y, "w": b.size.width, "h": b.size.height,
    ])
}

let out: [String: Any] = [
    "ms": ms,
    "px": [cg.width, cg.height],
    "count": lines.count,
    "lines": lines,
]
let data = try! JSONSerialization.data(withJSONObject: out)
print(String(data: data, encoding: .utf8)!)
