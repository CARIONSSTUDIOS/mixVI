// The app icon, drawn in code so the repository holds no image files.
// launcher.sh turns it into an .icns unless a custom launcher.icns exists.
import AppKit
import SwiftUI

@MainActor
enum Icon {
    static func image(size: CGFloat = 1024) -> NSBitmapImageRep? {
        guard let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: Int(size), pixelsHigh: Int(size),
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)
        else { return nil }
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        defer { NSGraphicsContext.restoreGraphicsState() }

        // Apple's icon grid: an 824-point rounded square in a 1024 canvas.
        let inset = size * 100 / 1024
        let tile = NSRect(x: inset, y: inset, width: size - inset * 2, height: size - inset * 2)
        let shape = NSBezierPath(roundedRect: tile, xRadius: tile.width * 0.225, yRadius: tile.width * 0.225)

        NSGraphicsContext.saveGraphicsState()
        let shadow = NSShadow()
        shadow.shadowColor = NSColor.black.withAlphaComponent(0.35)
        shadow.shadowBlurRadius = size * 0.03
        shadow.shadowOffset = NSSize(width: 0, height: -size * 0.012)
        shadow.set()
        NSColor.black.setFill()
        shape.fill()
        NSGraphicsContext.restoreGraphicsState()

        NSGraphicsContext.saveGraphicsState()
        shape.addClip()
        NSGradient(colors: [
            // Dusk: dark enough for the wordmark's warm V and I to stand out.
            NSColor(red: 0.07, green: 0.04, blue: 0.20, alpha: 1),
            NSColor(red: 0.20, green: 0.06, blue: 0.36, alpha: 1),
            NSColor(red: 0.50, green: 0.10, blue: 0.45, alpha: 1),
            NSColor(red: 0.80, green: 0.26, blue: 0.42, alpha: 1),
        ])?.draw(in: tile, angle: -90)
        // A sun low on the horizon.
        let sun = NSRect(x: tile.midX - tile.width * 0.26, y: tile.minY + tile.height * 0.12,
                         width: tile.width * 0.52, height: tile.width * 0.52)
        NSGradient(colors: [NSColor(red: 1, green: 0.62, blue: 0.42, alpha: 0.55),
                            NSColor(red: 1, green: 0.55, blue: 0.4, alpha: 0)])?
            .draw(in: NSBezierPath(ovalIn: sun), relativeCenterPosition: .zero)
        // Glass: a soft highlight over the top half.
        let shine = NSRect(x: tile.minX, y: tile.midY, width: tile.width, height: tile.height / 2)
        NSGradient(colors: [NSColor.white.withAlphaComponent(0.28), NSColor.white.withAlphaComponent(0)])?
            .draw(in: shine, angle: -90)
        NSGraphicsContext.restoreGraphicsState()

        NSColor.white.withAlphaComponent(0.45).setStroke()
        shape.lineWidth = size * 0.006
        shape.stroke()

        // The wordmark, as the window shows it.
        let renderer = ImageRenderer(content: Logo(size: size * 0.29).padding(size * 0.1))
        renderer.scale = 1
        if let logo = renderer.cgImage {
            let w = CGFloat(logo.width), h = CGFloat(logo.height)
            NSImage(cgImage: logo, size: NSSize(width: w, height: h))
                .draw(in: NSRect(x: tile.midX - w / 2, y: tile.midY - h / 2 + size * 0.03, width: w, height: h))
        }
        return rep
    }

    static func write(to path: String) -> Bool {
        guard let data = image()?.representation(using: .png, properties: [:]) else { return false }
        return FileManager.default.createFile(atPath: path, contents: data)
    }
}
