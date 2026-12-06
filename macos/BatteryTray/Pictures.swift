import AppKit
import ImageIO
import SwiftUI
import UniformTypeIdentifiers

/// The users' pictures for devices (macos/core/src/icons.rs keeps the files): read once and kept for as long as their
/// file stays as it is. A drawing (SVG, PDF) is kept as it is, to be drawn sharp at any size; any other picture is
/// kept small, at most `keptPixels` along a side, however large its file: no place shows it larger than a few dozen
/// points, and a photo of 16K would otherwise take hundreds of megabytes.
enum Pictures {
    /// Several times what any place shows (32 points in the open panel's preview, at 2x)
    static let keptPixels = 256
    /// As on Windows: no picture comes near it, it only keeps out a file picked by mistake
    static let maxFileBytes = 100 * 1024 * 1024

    private struct Kept {
        let written: Date?
        let size: Int?
        let image: NSImage?
    }

    private static let lock = NSLock()
    nonisolated(unsafe) private static var kept: [String: Kept] = [:]

    /// The picture of a file, as the app shows it; nil when there is none (no path, the file is gone or no picture).
    static func image(_ path: String?) -> NSImage? {
        guard let path, !path.isEmpty else { return nil }
        let attributes = try? FileManager.default.attributesOfItem(atPath: path)
        let written = attributes?[.modificationDate] as? Date
        let size = (attributes?[.size] as? NSNumber)?.intValue
        lock.lock()
        if let known = kept[path], known.written == written, known.size == size {
            lock.unlock()
            return known.image
        }
        lock.unlock()
        let image = attributes == nil ? nil : read(URL(fileURLWithPath: path))
        lock.lock()
        kept[path] = Kept(written: written, size: size, image: image)
        lock.unlock()
        return image
    }

    /// A file read as a picture: a drawing as it is, pixels made small as ImageIO reads them (the way up a photo's
    /// camera says it is to be shown).
    static func read(_ url: URL) -> NSImage? {
        let drawing = ["svg", "pdf", "icns"].contains(url.pathExtension.lowercased())
        if !drawing, let source = CGImageSourceCreateWithURL(url as CFURL, nil), CGImageSourceGetCount(source) > 0 {
            let options: [CFString: Any] = [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: keptPixels,
            ]
            if let small = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) {
                return NSImage(cgImage: small, size: NSSize(width: small.width, height: small.height))
            }
        }
        guard let image = NSImage(contentsOf: url), image.size.width > 0, image.size.height > 0,
              !image.representations.isEmpty
        else { return nil }
        return image
    }

    /// A file picked to be a device's picture: the picture, or the key of the text that says why it can't be one
    /// (src/loc.rs).
    enum Checked {
        case picture(NSImage)
        case refused(String)
    }

    static func check(_ url: URL) -> Checked {
        guard let size = (try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize else {
            return .refused("icon.error.read")
        }
        if size > maxFileBytes {
            return .refused("icon.error.big")
        }
        return read(url).map(Checked.picture) ?? .refused("icon.error.kind")
    }

    /// The pixels of a picture file, the way up it is shown; none for a drawing.
    static func pixelSize(_ url: URL) -> (Int, Int)? {
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
              let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = properties[kCGImagePropertyPixelWidth] as? Int,
              let height = properties[kCGImagePropertyPixelHeight] as? Int
        else { return nil }
        // EXIF orientations 5-8 turn it a quarter
        let turned = (properties[kCGImagePropertyOrientation] as? Int ?? 1) >= 5
        return turned ? (height, width) : (width, height)
    }

    /// The kinds of file the open panel offers: the pictures macOS reads, and PDF, which isn't filed as one
    static var types: [UTType] {
        [.image, .pdf, .svg]
    }

    /// A small copy of a picture for the desktop widgets, whose sandbox reads only their folder (the core names it,
    /// macos/core/src/widget.rs): a PNG `pixels` square, the picture whole in its middle.
    static func writeThumbnail(from: String, to: String, pixels: Int = 128) {
        guard let image = image(from), let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels, bitsPerSample: 8, samplesPerPixel: 4,
            hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)
        else { return }
        rep.size = NSSize(width: pixels, height: pixels)
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        NSGraphicsContext.current?.imageInterpolation = .high
        image.draw(in: fitted(image.size, in: NSRect(x: 0, y: 0, width: pixels, height: pixels)))
        NSGraphicsContext.restoreGraphicsState()
        guard let png = rep.representation(using: .png, properties: [:]) else { return }
        let target = URL(fileURLWithPath: to)
        try? FileManager.default.createDirectory(at: target.deletingLastPathComponent(),
                                                 withIntermediateDirectories: true)
        try? png.write(to: target, options: .atomic)
    }

    /// A picture of `size` as large as fits `box`, in its middle.
    static func fitted(_ size: NSSize, in box: NSRect) -> NSRect {
        guard size.width > 0, size.height > 0 else { return box }
        let scale = min(box.width / size.width, box.height / size.height)
        let (w, h) = (size.width * scale, size.height * scale)
        return NSRect(x: box.midX - w / 2, y: box.midY - h / 2, width: w, height: h)
    }
}

/// What stands for a device: the user's picture in its own colors, as a whole in a square as wide as the kind's
/// symbol is tall, or the kind's symbol. `faint`: the picture of a device that is off, as its symbol is grey.
struct DeviceGlyph: View {
    let kind: String
    let picture: String?
    let size: CGFloat
    var faint = false

    var body: some View {
        if let image = Pictures.image(picture) {
            Image(nsImage: image)
                .resizable()
                .interpolation(.high)
                .aspectRatio(contentMode: .fit)
                .frame(width: (size * 1.15).rounded(), height: (size * 1.15).rounded())
                .opacity(faint ? 0.45 : 1)
                .accessibilityHidden(true)
        } else {
            Image(systemName: symbol(kind))
                .font(.system(size: size))
                .accessibilityHidden(true)
        }
    }
}
