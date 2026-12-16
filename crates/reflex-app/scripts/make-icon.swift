// Draws the Reflex app icon (a white R on a dark squircle) and writes a 1024 px PNG. Usage: swift make-icon.swift out.png
// scripts/make-icon.sh turns it into assets/AppIcon.icns.
import AppKit

let size: CGFloat = 1024
let out = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "icon.png"
let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil, pixelsWide: Int(size), pixelsHigh: Int(size),
    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
    colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
let ctx = NSGraphicsContext.current!.cgContext

// macOS icon grid: 824 px body inside 1024, corner radius about 185.
let body = CGRect(x: 100, y: 100, width: 824, height: 824)
let squircle = NSBezierPath(roundedRect: body, xRadius: 185, yRadius: 185)
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -12), blur: 28,
              color: NSColor.black.withAlphaComponent(0.35).cgColor)
NSColor.black.setFill()
squircle.fill()
ctx.restoreGState()

ctx.saveGState()
squircle.addClip()
let space = CGColorSpaceCreateDeviceRGB()
let bg = CGGradient(colorsSpace: space, colors: [
    NSColor(calibratedRed: 0.16, green: 0.10, blue: 0.42, alpha: 1).cgColor,
    NSColor(calibratedRed: 0.05, green: 0.05, blue: 0.14, alpha: 1).cgColor,
] as CFArray, locations: [0, 1])!
ctx.drawLinearGradient(bg, start: CGPoint(x: 512, y: 924), end: CGPoint(x: 512, y: 100), options: [])
ctx.restoreGState()

// A bold white R, centred.
let font = NSFont.systemFont(ofSize: 600, weight: .heavy)
let text = NSAttributedString(string: "R", attributes: [
    .font: font, .foregroundColor: NSColor.white,
])
// draw(at:) places the line box; the baseline sits -descender above it.
let x = 512 - text.size().width / 2
let y = 512 - font.capHeight / 2 + font.descender
text.draw(at: CGPoint(x: x, y: y))

NSGraphicsContext.current = nil
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: out))
