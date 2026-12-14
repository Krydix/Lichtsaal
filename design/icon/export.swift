#!/usr/bin/env swift
// Run from the repository root with: swift design/icon/export.swift
import AppKit

let artwork = NSImage(byReferencingFile: "design/icon/projector.png")!
precondition(artwork.isValid && artwork.size.width == artwork.size.height)

func export(_ size: Int, _ path: String, dock: Bool = false) throws {
    let alpha: CGImageAlphaInfo = dock ? .premultipliedLast : .none
    let bitmap = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8,
        bytesPerRow: size * (dock ? 2 : 1), space: CGColorSpace(name: CGColorSpace.genericGrayGamma2_2)!,
        bitmapInfo: alpha.rawValue)!
    let context = NSGraphicsContext(cgContext: bitmap, flipped: false)
    NSGraphicsContext.saveGraphicsState()
    defer { NSGraphicsContext.restoreGraphicsState() }
    NSGraphicsContext.current = context
    context.imageInterpolation = .high
    var bounds = CGRect(x: 0, y: 0, width: size, height: size)

    // The phone supplies its own mask. The standalone Mac binary needs the
    // inset, continuous corners and shadow in the Dock image itself.
    if dock {
        context.cgContext.clear(bounds)
        bounds = bounds.insetBy(dx: 100, dy: 100)
        let outline = NSBezierPath()
        func curve(_ x: CGFloat) -> CGFloat { copysign(pow(abs(x), 2 / 4.8), x) }
        for i in 0..<512 {
            let angle = CGFloat(i) * .pi / 256
            let p = CGPoint(x: bounds.midX + bounds.width / 2 * curve(cos(angle)),
                            y: bounds.midY + bounds.height / 2 * curve(sin(angle)))
            if i == 0 { outline.move(to: p) } else { outline.line(to: p) }
        }
        outline.close()
        context.cgContext.saveGState()
        context.cgContext.setShadow(offset: CGSize(width: 0, height: -12), blur: 20,
                                    color: NSColor.black.withAlphaComponent(0.35).cgColor)
        NSColor.black.setFill()
        outline.fill()
        context.cgContext.restoreGState()
        outline.addClip()
    }
    artwork.draw(in: bounds, from: .zero, operation: .sourceOver, fraction: 1)
    let image = NSBitmapImageRep(cgImage: bitmap.makeImage()!)
    try image.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: path))
}

try export(180, "public/apple-touch-icon.png")
try export(192, "public/icon-192.png")
try export(512, "public/icon-512.png")
try export(1024, "crates/app/src/dock.png", dock: true)
