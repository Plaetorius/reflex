// Draws the Reflex app icon (the white cat of the pill on the dark indigo
// rounded square) and writes a 1024 px PNG. Usage, as make-icon.sh does it:
//   swiftc make-icon.swift ../swift/Sources/ReflexShellCore/CatShape.swift -o make-icon && ./make-icon out.png
// (compiled as main.swift with the shell's CatShape, so the icon, the
// menu-bar image and the pill's face are the same cat). scripts/make-icon.sh
// turns it into assets/AppIcon.icns.
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

let side = 1024
let out = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "icon.png"
let ctx = CGContext(data: nil, width: side, height: side, bitsPerComponent: 8, bytesPerRow: 0,
                    space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
AppIconArt.draw(in: ctx, side: CGFloat(side))
let image = ctx.makeImage()!
let dest = CGImageDestinationCreateWithURL(URL(fileURLWithPath: out) as CFURL, UTType.png.identifier as CFString, 1, nil)!
CGImageDestinationAddImage(dest, image, nil)
guard CGImageDestinationFinalize(dest) else { fatalError("could not write \(out)") }
