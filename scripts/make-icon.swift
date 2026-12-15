#!/usr/bin/env swift
//
// Draws the RustDive app icon and writes RustDive.icns.
//
// The icon is source, not an exported file. A binary that somebody once drew
// in a graphics program cannot be reviewed, cannot be corrected without that
// program, and drifts silently when the name or the accent colour changes.
// Here the same input produces the same pixels: no random numbers, no
// timestamps, no text — and therefore no font, no font licence and nothing
// that shifts when a system font is updated.
//
// The motif is the product: a surface line and a descent below it. Two
// chevrons instead of one, the lower one in a deeper rust, because a single
// chevron is a download button and two read as depth.
//
// Small sizes are not the big design shrunk. 16 and 32 px are the two
// representations of the same 16 pt icon, so both take the simplified design —
// otherwise the icon would change shape between a Retina and a non-Retina
// screen. From 64 px (32 pt at @2x) the second chevron and the wider gap are
// back.
//
// Usage:  swift scripts/make-icon.swift <output-directory>
//         -> <output-directory>/RustDive.iconset/*.png
//         -> <output-directory>/RustDive.icns
//
// Determinism was checked, not assumed: two runs on this machine produce the
// same sha256 for the .icns.

import CoreGraphics
import Foundation
import ImageIO

/// The canvas the shapes are designed on. Everything below is written in these
/// units and scaled to the pixel size being rendered, so a size is a scale
/// factor, not a second design.
let canvas: CGFloat = 1024

/// macOS draws an app icon on its own grid: the rounded square is 824 of 1024
/// and the rest is the shadow-free margin the Dock keeps. An icon that fills
/// the canvas looks larger than every neighbour in the Dock.
let margin: CGFloat = 100

/// A superellipse with this exponent is the shape Big Sur and later use for
/// icons: flat sides, corners that turn without a visible radius.
let cornerExponent: CGFloat = 5

// MARK: - Palette

/// sRGB, because the PNGs are written into an sRGB colour space and nothing
/// else is involved. A Display P3 icon would be brighter on this machine and
/// different on the next one.
func color(_ hex: UInt32, alpha: CGFloat = 1) -> CGColor {
    CGColor(
        srgbRed: CGFloat((hex >> 16) & 0xFF) / 255,
        green: CGFloat((hex >> 8) & 0xFF) / 255,
        blue: CGFloat(hex & 0xFF) / 255,
        alpha: alpha
    )
}

/// Deep water. Dark, so that the light surface and the rust chevrons carry the
/// contrast; the Dock sits on light and dark desktops both.
let background = color(0x101A24)
/// The surface itself: a cool grey, not white. White at 16 px reads as a line
/// of text rendering, grey reads as water.
let surface = color(0x9FB6C9)
/// Rust, from the name. The only warm colour in the icon, so it is what the
/// eye finds first.
let rust = color(0xE4683A)
/// The same rust, one step under. A second chevron at half opacity over the
/// navy lands on #7A412F — a brown that reads like a mistake rather than like
/// depth, and every screenshot of it shows that. A chosen colour does not.
let deeperRust = color(0xA34A2A)

// MARK: - Geometry, in canvas units

/// Where the surface line sits, and how far it reaches. It stops short of the
/// rounded edge on both sides, so the shape of the icon stays visible above it.
let surfaceY: CGFloat = 770
let surfaceHalfWidth: CGFloat = 268
let surfaceWidth: CGFloat = 56

/// The first chevron: apex, half width and how far the two arms rise.
let chevronApexY: CGFloat = 523
let chevronHalfWidth: CGFloat = 162
let chevronRise: CGFloat = 108
let chevronWidth: CGFloat = 78

/// The second chevron is the same shape, moved down and in the deeper rust:
/// the descent continues, it does not shrink.
let chevronGap: CGFloat = 258

/// The three blocks — surface, first chevron, second chevron — sit on one
/// rhythm: 126 units of margin, then 72 between every two of them. Laid out by
/// measurement (824 = 126 + 56 + 72 + 186 + 72 + 186 + 126), not by eye; the
/// first attempt had the chevrons 43 units from the surface line, which read
/// as one thick double arrow at Dock size.

/// Below this many pixels the design loses its second chevron and grows
/// thicker strokes and a taller first one. Measured on this machine by
/// rendering all three candidates at 16 px and looking: the full design gives
/// two chevrons of 1.3 px each — a grey smear; the same chevron at full
/// thickness reads as a flat "M"; only the taller, narrower one below still
/// reads as an arrow at 8 px wide.
let smallBelowPixels = 32
let smallSurfaceY: CGFloat = 716
let smallSurfaceHalfWidth: CGFloat = 250
let smallSurfaceWidth: CGFloat = 130
let smallChevronApexY: CGFloat = 350
let smallChevronHalfWidth: CGFloat = 176
let smallChevronRise: CGFloat = 236
let smallChevronWidth: CGFloat = 104

/// The stroke never falls below this many device pixels. It is the one number
/// that is not part of the design: without a floor, an 82-unit stroke is
/// 1.28 px at 16 px and disappears into the background.
let minimumStrokePixels: CGFloat = 1.75
let minimumStrokePixelsSmall: CGFloat = 2

// MARK: - Drawing

/// The rounded square, sampled as a superellipse.
///
/// 720 points on a 1024 canvas: a corner that is drawn with fewer segments
/// shows facets at 1024 px, which is exactly the size Finder uses for a Get
/// Info window.
func squircle(center: CGFloat, radius: CGFloat, exponent: CGFloat) -> CGPath {
    let path = CGMutablePath()
    let points = 720
    // `pow` is not defined for a negative base, so the magnitude is raised
    // and the sign put back afterwards. That is the superellipse itself.
    func axis(_ value: CGFloat) -> CGFloat {
        let magnitude = pow(abs(value), 2 / exponent)
        return value < 0 ? -magnitude : magnitude
    }
    for i in 0...points {
        let t = CGFloat(i) / CGFloat(points) * 2 * .pi
        let point = CGPoint(
            x: center + radius * axis(cos(t)),
            y: center + radius * axis(sin(t))
        )
        if i == 0 {
            path.move(to: point)
        } else {
            path.addLine(to: point)
        }
    }
    path.closeSubpath()
    return path
}

/// A chevron pointing down: two arms from an apex.
func chevron(apexY: CGFloat, halfWidth: CGFloat, rise: CGFloat) -> CGPath {
    let path = CGMutablePath()
    path.move(to: CGPoint(x: canvas / 2 - halfWidth, y: apexY + rise))
    path.addLine(to: CGPoint(x: canvas / 2, y: apexY))
    path.addLine(to: CGPoint(x: canvas / 2 + halfWidth, y: apexY + rise))
    return path
}

func strokeWidth(_ designed: CGFloat, pixels: Int) -> CGFloat {
    let scale = CGFloat(pixels) / canvas
    let floor = pixels <= smallBelowPixels ? minimumStrokePixelsSmall : minimumStrokePixels
    return max(designed, floor / scale)
}

func render(pixels: Int) -> CGImage {
    guard let space = CGColorSpace(name: CGColorSpace.sRGB),
          let context = CGContext(
              data: nil,
              width: pixels,
              height: pixels,
              bitsPerComponent: 8,
              bytesPerRow: 0,
              space: space,
              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
          )
    else {
        fatal("no bitmap context for \(pixels) px")
    }

    context.setShouldAntialias(true)
    context.scaleBy(x: CGFloat(pixels) / canvas, y: CGFloat(pixels) / canvas)

    let small = pixels <= smallBelowPixels

    // The background. Drawn as a path, not as a loaded PNG: the shape is a
    // shape, and a mask file would be a second source of truth.
    context.addPath(squircle(center: canvas / 2, radius: canvas / 2 - margin, exponent: cornerExponent))
    context.setFillColor(background)
    context.fillPath()

    context.setLineCap(.round)
    context.setLineJoin(.round)

    let lineY = small ? smallSurfaceY : surfaceY
    let lineHalf = small ? smallSurfaceHalfWidth : surfaceHalfWidth
    context.setStrokeColor(surface)
    context.setLineWidth(strokeWidth(small ? smallSurfaceWidth : surfaceWidth, pixels: pixels))
    context.move(to: CGPoint(x: canvas / 2 - lineHalf, y: lineY))
    context.addLine(to: CGPoint(x: canvas / 2 + lineHalf, y: lineY))
    context.strokePath()

    let apex = small ? smallChevronApexY : chevronApexY
    let half = small ? smallChevronHalfWidth : chevronHalfWidth
    let rise = small ? smallChevronRise : chevronRise

    context.setStrokeColor(rust)
    context.setLineWidth(strokeWidth(small ? smallChevronWidth : chevronWidth, pixels: pixels))
    context.addPath(chevron(apexY: apex, halfWidth: half, rise: rise))
    context.strokePath()

    if !small {
        context.setStrokeColor(deeperRust)
        context.addPath(chevron(apexY: apex - chevronGap, halfWidth: half, rise: rise))
        context.strokePath()
    }

    guard let image = context.makeImage() else {
        fatal("no image from the \(pixels) px context")
    }
    return image
}

// MARK: - Output

/// The ten representations macOS asks for, as `iconutil` names them. Which one
/// ends up on screen depends on the tile size and the panel; measured on this
/// 2x machine through NSImage, a 16 pt Dock tile resolves to the 32 px
/// representation and a 128 pt Get Info window to the 256 px one.
let reps: [(name: String, pixels: Int)] = [
    ("icon_16x16", 16),
    ("icon_16x16@2x", 32),
    ("icon_32x32", 32),
    ("icon_32x32@2x", 64),
    ("icon_128x128", 128),
    ("icon_128x128@2x", 256),
    ("icon_256x256", 256),
    ("icon_256x256@2x", 512),
    ("icon_512x512", 512),
    ("icon_512x512@2x", 1024),
]

func fatal(_ message: String) -> Never {
    FileHandle.standardError.write(Data("make-icon: \(message)\n".utf8))
    exit(1)
}

func write(_ image: CGImage, to url: URL) {
    guard let destination = CGImageDestinationCreateWithURL(url as CFURL, "public.png" as CFString, 1, nil) else {
        fatal("cannot create \(url.lastPathComponent)")
    }
    CGImageDestinationAddImage(destination, image, nil)
    guard CGImageDestinationFinalize(destination) else {
        fatal("cannot write \(url.lastPathComponent)")
    }
    // Read back, because a written file is not a correct file: the size is what
    // `iconutil` judges, and a mismatch here is the difference between an icon
    // set and a set with one rep that the Dock never uses.
    guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
          let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
          let width = properties[kCGImagePropertyPixelWidth] as? Int,
          let height = properties[kCGImagePropertyPixelHeight] as? Int
    else {
        fatal("\(url.lastPathComponent) cannot be read back")
    }
    let expected = Int(image.width)
    if width != expected || height != expected {
        fatal("\(url.lastPathComponent) is \(width)x\(height), expected \(expected)")
    }
}

let arguments = CommandLine.arguments
if arguments.count != 2 {
    fatal("usage: swift scripts/make-icon.swift <output-directory>")
}

let output = URL(fileURLWithPath: arguments[1], isDirectory: true)
let iconset = output.appendingPathComponent("RustDive.iconset", isDirectory: true)
let icns = output.appendingPathComponent("RustDive.icns")

// Removed first: a PNG left over from an older run would be packed next to the
// new ones, and iconutil does not judge names it does not know.
try? FileManager.default.removeItem(at: iconset)
do {
    try FileManager.default.createDirectory(at: iconset, withIntermediateDirectories: true)
} catch {
    fatal("cannot create \(iconset.path): \(error)")
}

for rep in reps {
    write(render(pixels: rep.pixels), to: iconset.appendingPathComponent("\(rep.name).png"))
}

// `iconutil` is the only program that writes the container format Apple's own
// tools read. Assembling it by hand would be a hundred lines of a format whose
// edge cases are not documented.
let tool = Process()
tool.executableURL = URL(fileURLWithPath: "/usr/bin/iconutil")
tool.arguments = ["-c", "icns", "-o", icns.path, iconset.path]
try? FileManager.default.removeItem(at: icns)
do {
    try tool.run()
} catch {
    fatal("cannot run iconutil: \(error)")
}
tool.waitUntilExit()
if tool.terminationStatus != 0 {
    fatal("iconutil failed with \(tool.terminationStatus)")
}

let written = (try? FileManager.default.attributesOfItem(atPath: icns.path))?[.size] as? Int ?? 0
print("  RustDive.icns: \(reps.count) sizes, 16-1024 px, \(written) bytes")
