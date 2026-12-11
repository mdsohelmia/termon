// Builds the macOS app icon from a piece of artwork: crops it to a square and
// places it in Apple's icon grid (824 pt rounded body on a 1024 pt transparent
// canvas). Usage:
//   swift scripts/make-app-icon.swift <in.png> <out.png> [keep] [centre-y]
// `keep` is the share of the shorter side kept (default 0.74), `centre-y` the
// square's vertical centre as a share of the height from the top (0.47).
import AppKit
import CoreGraphics

let args = CommandLine.arguments
guard args.count == 3 || args.count == 5,
      let source = NSImage(contentsOfFile: args[1])?
        .cgImage(forProposedRect: nil, context: nil, hints: nil)
else {
    FileHandle.standardError.write("usage: make-app-icon <in.png> <out.png> [keep] [centre-y]\n".data(using: .utf8)!)
    exit(1)
}

// Take a centred square around the artwork, keeping some of the glow.
let keep = args.count == 5 ? Double(args[3]) ?? 0.74 : 0.74
let centreY = args.count == 5 ? Double(args[4]) ?? 0.47 : 0.47
let side = Int(Double(min(source.width, source.height)) * keep)
let crop = CGRect(
    x: (source.width - side) / 2,
    y: Int(Double(source.height) * centreY) - side / 2,
    width: side, height: side)
guard let square = source.cropping(to: crop) else { exit(1) }

let canvas = 1024
let body = CGRect(x: 100, y: 100, width: 824, height: 824)
let space = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(
    data: nil, width: canvas, height: canvas, bitsPerComponent: 8, bytesPerRow: 0,
    space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
ctx.interpolationQuality = .high
// A soft drop shadow, as on system icons.
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -10), blur: 24,
              color: CGColor(gray: 0, alpha: 0.35))
let shape = CGPath(roundedRect: body, cornerWidth: 185, cornerHeight: 185, transform: nil)
ctx.addPath(shape)
ctx.setFillColor(CGColor(gray: 0, alpha: 1))
ctx.fillPath()
ctx.restoreGState()
ctx.addPath(shape)
ctx.clip()
ctx.draw(square, in: body)

let rep = NSBitmapImageRep(cgImage: ctx.makeImage()!)
try! rep.representation(using: .png, properties: [:])!
    .write(to: URL(fileURLWithPath: args[2]))
