#!/usr/bin/env python3
"""Generate Pastlify's repository artwork with native macOS frameworks only.

NOTE(AI): system Python has no PyObjC/Quartz bindings, so this Python entry
point emits and runs a tiny Swift renderer.  The renderer uses AppKit,
CoreGraphics and Quartz from the macOS SDK; there are no pip packages, no
third-party tools and no network calls.  Keeping the entry point as a Python
script makes `scripts/make_assets.py` reproducible from the project root.

Outputs (written to the project root):
  icon.png            512x512   downscaled approved app icon
  banner.png          1280x360  English GitHub banner
  banner-ru.png       1280x360  Russian GitHub banner
  social-preview.png  1280x640  social/share preview
"""

import pathlib
import subprocess
import sys
import tempfile

SWIFT_SOURCE = r'''
import AppKit
import CoreGraphics
import CoreFoundation
import CoreText
import Foundation
import Quartz

let args = CommandLine.arguments
let root = args.count > 1 ? args[1] : FileManager.default.currentDirectoryPath
let iconPath = (root as NSString).appendingPathComponent("Resources/AppIcon_1024.png")

// NOTE(AI): exact Pastlify palette. NSColor(srgbRed:...) avoids calibrated
// display profiles shifting #1E1E20 / #28282C / #0A84FF in exported PNGs.
func rgb(_ value: UInt32, _ alpha: CGFloat = 1.0) -> NSColor {
    let r = CGFloat((value >> 16) & 0xFF) / 255.0
    let g = CGFloat((value >> 8) & 0xFF) / 255.0
    let b = CGFloat(value & 0xFF) / 255.0
    return NSColor(srgbRed: r, green: g, blue: b, alpha: alpha)
}

let graphite = rgb(0x1E1E20)
let graphiteSoft = rgb(0x232327)
let card = rgb(0x28282C)
let cardRaised = rgb(0x303036)
let cardEdge = rgb(0x3A3A40)
let blue = rgb(0x0A84FF)
let blueDeep = rgb(0x0060DF)
let primaryText = rgb(0xF5F5F7)
let secondaryText = rgb(0x98989D)
let green = rgb(0x30D158)
let orange = rgb(0xFF9F0A)

// NOTE(AI): NSBitmapImageRep's graphics context is AppKit's bottom-left
// coordinate space. Layout helpers accept familiar top-left coordinates.
func box(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat, _ H: CGFloat) -> NSRect {
    NSRect(x: x, y: H - y - h, width: w, height: h)
}

func fillRect(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat, _ H: CGFloat, _ color: NSColor) {
    color.setFill()
    NSBezierPath(rect: box(x, y, w, h, H)).fill()
}

func fillRound(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat, _ radius: CGFloat, _ H: CGFloat, _ color: NSColor) {
    color.setFill()
    NSBezierPath(roundedRect: box(x, y, w, h, H), xRadius: radius, yRadius: radius).fill()
}

func strokeRound(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat, _ radius: CGFloat, _ H: CGFloat, _ color: NSColor, _ width: CGFloat = 1.0) {
    color.setStroke()
    let path = NSBezierPath(roundedRect: box(x, y, w, h, H), xRadius: radius, yRadius: radius)
    path.lineWidth = width
    path.stroke()
}

func drawText(_ string: String, _ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat,
              _ H: CGFloat, font: NSFont, color: NSColor, align: NSTextAlignment = .left) {
    let paragraph = NSMutableParagraphStyle()
    paragraph.alignment = align
    paragraph.lineBreakMode = .byWordWrapping
    paragraph.maximumLineHeight = font.pointSize * 1.25
    let attributes: [NSAttributedString.Key: Any] = [
        .font: font,
        .foregroundColor: color,
        .paragraphStyle: paragraph,
    ]
    NSAttributedString(string: string, attributes: attributes)
        .draw(with: box(x, y, w, h, H), options: [.usesLineFragmentOrigin], context: nil)
}

@discardableResult
func pill(_ x: CGFloat, _ y: CGFloat, _ H: CGFloat, _ title: String,
          fill: NSColor, text: NSColor, font: NSFont,
          paddingX: CGFloat = 14, paddingY: CGFloat = 6) -> CGFloat {
    guard let context = NSGraphicsContext.current else { return 0 }

    // NOTE(AI): AppKit's NSStringDrawing with .center aligns the line fragment,
    // not the glyph box, and fixed pill widths make padding drift. Measure the
    // real CoreText line and derive the capsule size from it instead.
    let attributes: [CFString: Any] = [
        kCTFontAttributeName: font as CTFont,
        kCTForegroundColorAttributeName: text.cgColor,
    ]
    let attributed = CFAttributedStringCreate(kCFAllocatorDefault, title as CFString, attributes as CFDictionary)!
    let line = CTLineCreateWithAttributedString(attributed)
    var ascent: CGFloat = 0
    var descent: CGFloat = 0
    var leading: CGFloat = 0
    let textWidth = CGFloat(CTLineGetTypographicBounds(line, &ascent, &descent, &leading))
    let pillWidth = ceil(textWidth + paddingX * 2)
    let pillHeight = ceil(ascent + descent + leading + paddingY * 2)

    fillRound(x, y, pillWidth, pillHeight, pillHeight / 2, H, fill)

    // NOTE(AI): the bitmap context is bottom-left, but layout y is top-left.
    // Centering the font's capHeight around the capsule center puts the visible
    // glyph box exactly in the middle instead of relying on line-fragment origin.
    let textX = x + (pillWidth - textWidth) / 2
    let baselineTop = y + (pillHeight + font.capHeight) / 2
    context.cgContext.textPosition = CGPoint(x: textX, y: H - baselineTop)
    CTLineDraw(line, context.cgContext)
    return pillWidth
}

func drawIcon(_ context: NSGraphicsContext, _ x: CGFloat, _ y: CGFloat, _ size: CGFloat, _ H: CGFloat) {
    guard let image = NSImage(contentsOfFile: iconPath) else { return }
    context.imageInterpolation = .high
    image.draw(in: box(x, y, size, size, H))
}

func paintBackground(_ context: NSGraphicsContext, _ W: CGFloat, _ H: CGFloat, glow: CGPoint?) {
    let gradient = NSGradient(colors: [graphite, graphiteSoft])!
    gradient.draw(in: NSRect(x: 0, y: 0, width: W, height: H), angle: 270)

    // NOTE(AI): radial CGGradient is Quartz-level; it gives the restrained
    // blue bloom without adding any image asset or third-party blur routine.
    if let center = glow {
        let cg = context.cgContext
        let colors = [
            blue.withAlphaComponent(0.20).cgColor,
            blue.withAlphaComponent(0.0).cgColor,
        ] as CFArray
        if let radial = CGGradient(colorsSpace: CGColorSpaceCreateDeviceRGB(),
                                   colors: colors, locations: [0.0, 1.0]) {
            cg.drawRadialGradient(radial, startCenter: center, startRadius: 0,
                                  endCenter: center, endRadius: 430, options: [])
        }
    }

    for x in stride(from: CGFloat(24), to: W - 16, by: 32) {
        for y in stride(from: CGFloat(24), to: H - 16, by: 32) {
            fillRound(x, y, 2, 2, 1, H, blue.withAlphaComponent(0.055))
        }
    }
}

func drawSettingsMock(_ context: NSGraphicsContext, _ W: CGFloat, _ H: CGFloat,
                      x: CGFloat, y: CGFloat, w: CGFloat, h: CGFloat, ru: Bool, compact: Bool = false) {
    let cg = context.cgContext
    cg.saveGState()
    cg.setShadow(offset: CGSize(width: 0, height: -12), blur: 28,
                 color: rgb(0x000000, 0.42).cgColor)
    fillRound(x, y, w, h, 18, H, card)
    cg.restoreGState()
    strokeRound(x, y, w, h, 18, H, cardEdge)

    let titleSize: CGFloat = compact ? 15 : 17
    drawText(ru ? "Настройки Pastlify" : "Pastlify Settings",
             x + 22, y + 16, w - 80, 28, H,
             font: NSFont.boldSystemFont(ofSize: titleSize), color: primaryText)
    drawIcon(context, x + w - 58, y + 12, 34, H)
    fillRect(x + 20, y + 54, w - 40, 1, H, cardEdge.withAlphaComponent(0.75))

    fillRound(x + 20, y + 68, w - 40, 66, 10, H, cardRaised)
    drawText(ru ? "АКТИВАЦИЯ" : "ACTIVATION",
             x + 34, y + 77, w - 68, 16, H,
             font: NSFont.boldSystemFont(ofSize: 9), color: secondaryText)
    let half = (w - 88) / 2.0
    fillRound(x + 34, y + 98, half, 24, 6, H, blue)
    drawText("Cmd + V", x + 34, y + 100, half, 20, H,
             font: NSFont.systemFont(ofSize: 11, weight: .medium), color: primaryText, align: .center)
    fillRound(x + 42 + half, y + 98, half, 24, 6, H, rgb(0x1E1E20))
    drawText("Ctrl + V", x + 42 + half, y + 100, half, 20, H,
             font: NSFont.systemFont(ofSize: 11), color: secondaryText, align: .center)

    fillRound(x + 20, y + 144, w - 40, 66, 10, H, cardRaised)
    drawText(ru ? "ИСТОРИЯ" : "HISTORY",
             x + 34, y + 153, w - 68, 16, H,
             font: NSFont.boldSystemFont(ofSize: 9), color: secondaryText)
    // NOTE(AI): the mock mirrors the shipped compact History card: no limit
    // slider, only the EN/RU switch. Keep artwork in sync with the real UI.
    drawText(ru ? "Язык" : "Language",
             x + 34, y + 176, 90, 20, H,
             font: NSFont.systemFont(ofSize: 10), color: secondaryText)
    let ruActive = ru
    fillRound(x + w - 58, y + 172, 40, 24, 6, H, ruActive ? blue : rgb(0x1E1E20))
    drawText("RU", x + w - 58, y + 174, 40, 20, H,
             font: NSFont.systemFont(ofSize: 10, weight: .medium),
             color: ruActive ? primaryText : secondaryText, align: .center)
    fillRound(x + w - 104, y + 172, 40, 24, 6, H, ruActive ? rgb(0x1E1E20) : blue)
    drawText("EN", x + w - 104, y + 174, 40, 20, H,
             font: NSFont.systemFont(ofSize: 10, weight: .medium),
             color: ruActive ? secondaryText : primaryText, align: .center)

    fillRound(x + 20, y + h - 44, w - 40, 30, 8, H, blue)
    drawText(ru ? "Сохранить и закрыть" : "Save & Close",
             x + 20, y + h - 42, w - 40, 26, H,
             font: NSFont.systemFont(ofSize: 12, weight: .semibold), color: primaryText, align: .center)
}

func drawCaretMock(_ context: NSGraphicsContext, _ W: CGFloat, _ H: CGFloat,
                   x: CGFloat, y: CGFloat, w: CGFloat, h: CGFloat) {
    let cg = context.cgContext
    cg.saveGState()
    cg.setShadow(offset: CGSize(width: 0, height: -18), blur: 36,
                 color: rgb(0x000000, 0.48).cgColor)
    fillRound(x, y, w, h, 16, H, card)
    cg.restoreGState()
    strokeRound(x, y, w, h, 16, H, cardEdge)

    drawText("HISTORY AT CARET", x + 26, y + 22, w - 52, 20, H,
             font: NSFont.boldSystemFont(ofSize: 11), color: secondaryText)
    fillRect(x + 26, y + 50, w - 52, 1, H, cardEdge.withAlphaComponent(0.7))

    let rowX = x + 16
    let rowW = w - 32
    let rows = [
        ("let status = clipboard.latest()", "12:41", true),
        ("cargo test --release", "12:38", false),
        ("https://github.com/mrpixoff/Pastlify", "12:35", false),
        ("Notes for the beta release", "12:29", false),
    ]
    var rowY = y + 66
    for (title, time, selected) in rows {
        if selected {
            fillRound(rowX, rowY, rowW, 52, 10, H, blue.withAlphaComponent(0.20))
            strokeRound(rowX, rowY, rowW, 52, 10, H, blue.withAlphaComponent(0.65))
            fillRound(rowX, rowY + 10, 3, 32, 1.5, H, blue)
        }
        drawText(title, rowX + (selected ? 18 : 14), rowY + 10, rowW - 100, 20, H,
                 font: NSFont.systemFont(ofSize: 14, weight: selected ? .medium : .regular),
                 color: selected ? primaryText : rgb(0xD1D1D6))
        drawText(time, rowX + rowW - 64, rowY + 12, 50, 18, H,
                 font: NSFont.systemFont(ofSize: 10), color: secondaryText, align: .right)
        rowY += 60
    }

    fillRect(x + 26, y + h - 60, w - 52, 1, H, cardEdge.withAlphaComponent(0.7))
    pill(x + 26, y + h - 44, H, "1 - 9 to paste",
         fill: rgb(0x1E1E20), text: secondaryText, font: NSFont.systemFont(ofSize: 10))
    pill(x + 152, y + h - 44, H, "EN / RU",
         fill: rgb(0x1E1E20), text: secondaryText, font: NSFont.systemFont(ofSize: 10))
}

func canvas(_ width: Int, _ height: Int, paint: (NSGraphicsContext, CGFloat, CGFloat) -> Void) -> NSBitmapImageRep {
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil,
                               pixelsWide: width, pixelsHigh: height,
                               bitsPerSample: 8, samplesPerPixel: 4,
                               hasAlpha: true, isPlanar: false,
                               colorSpaceName: .deviceRGB,
                               bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.saveGraphicsState()
    let context = NSGraphicsContext(bitmapImageRep: rep)!
    NSGraphicsContext.current = context
    context.imageInterpolation = .high
    let cg = context.cgContext
    cg.clear(CGRect(x: 0, y: 0, width: width, height: height))
    paint(context, CGFloat(width), CGFloat(height))
    NSGraphicsContext.restoreGraphicsState()
    return rep
}

func save(_ rep: NSBitmapImageRep, _ name: String) throws {
    guard let data = rep.representation(using: .png, properties: [:]) else {
        throw NSError(domain: "PastlifyAssets", code: 1, userInfo: [NSLocalizedDescriptionKey: "PNG encoding failed for \(name)"])
    }
    let url = URL(fileURLWithPath: (root as NSString).appendingPathComponent(name))
    try data.write(to: url)
    print("generated \(name)")
}

do {
    // Approved 1024px source icon, downsampled by AppKit with high interpolation.
    let icon = canvas(512, 512) { context, W, H in
        context.imageInterpolation = .high
        if let image = NSImage(contentsOfFile: iconPath) {
            image.draw(in: NSRect(x: 0, y: 0, width: W, height: H))
        } else {
            fillRound(0, 0, W, H, 108, H, graphite)
            drawText("P", 0, 120, W, 260, H, font: NSFont.boldSystemFont(ofSize: 220),
                     color: primaryText, align: .center)
        }
    }
    try save(icon, "icon.png")

    func banner(ru: Bool) -> NSBitmapImageRep {
        canvas(1280, 360) { context, W, H in
            paintBackground(context, W, H, glow: CGPoint(x: W - 150, y: H - 40))

            pill(64, 46, H,
                 ru ? "ПУБЛИЧНАЯ БЕТА · v0.1.0-beta" : "PUBLIC BETA · v0.1.0-beta",
                 fill: blue.withAlphaComponent(0.18), text: blue,
                 font: NSFont.boldSystemFont(ofSize: 10))

            drawText("Pastlify", 60, 84, 620, 78, H,
                     font: NSFont.boldSystemFont(ofSize: 58), color: primaryText)
            drawText(ru ? "История буфера прямо у каретки."
                        : "Clipboard history right at your caret.",
                     64, 166, 610, 46, H,
                     font: NSFont.systemFont(ofSize: 21, weight: .light), color: secondaryText)
            drawText(ru ? "Короткое Cmd+V — вставка. Долгое — нативное меню."
                        : "Short Cmd+V pastes. Hold it — the menu appears.",
                     64, 214, 610, 30, H,
                     font: NSFont.systemFont(ofSize: 14), color: rgb(0xD1D1D6))

            pill(64, 268, H, "Cmd + V  ·  hold",
                 fill: card, text: primaryText, font: NSFont.systemFont(ofSize: 11, weight: .medium))
            pill(284, 268, H, "EN · RU",
                 fill: card, text: secondaryText, font: NSFont.systemFont(ofSize: 11, weight: .medium))
            drawText(ru ? "Нативно на Rust · ~11 МБ ОЗУ · без телеметрии"
                        : "Native Rust · ~11 MB RAM · no telemetry",
                     64, 312, 610, 22, H,
                     font: NSFont.systemFont(ofSize: 11), color: secondaryText)

            drawSettingsMock(context, W, H, x: 812, y: 46, w: 404, h: 268, ru: ru, compact: true)
        }
    }

    try save(banner(ru: false), "banner.png")
    try save(banner(ru: true), "banner-ru.png")

    let social = canvas(1280, 640) { context, W, H in
        paintBackground(context, W, H, glow: CGPoint(x: 1060, y: H - 90))

        drawIcon(context, 72, 58, 124, H)
        pill(72, 206, H, "PUBLIC BETA · v0.1.0-beta",
             fill: blue.withAlphaComponent(0.18), text: blue,
             font: NSFont.boldSystemFont(ofSize: 11))

        drawText("Pastlify", 68, 250, 540, 88, H,
                 font: NSFont.boldSystemFont(ofSize: 66), color: primaryText)
        drawText("Clipboard history, right where you type.", 72, 344, 520, 96, H,
                 font: NSFont.systemFont(ofSize: 25, weight: .light), color: rgb(0xD1D1D6))
        drawText("Hold Cmd+V for a native menu at your text caret.", 72, 454, 520, 32, H,
                 font: NSFont.systemFont(ofSize: 15), color: secondaryText)
        drawText("Native Rust · EN / RU · macOS 13+ · MIT", 72, 500, 520, 28, H,
                 font: NSFont.systemFont(ofSize: 13), color: secondaryText)

        pill(72, 556, H, "No Electron", fill: card, text: primaryText,
             font: NSFont.systemFont(ofSize: 11, weight: .medium))
        pill(210, 556, H, "~11 MB RAM", fill: card, text: primaryText,
             font: NSFont.systemFont(ofSize: 11, weight: .medium))

        drawCaretMock(context, W, H, x: 668, y: 92, w: 540, h: 456)
    }
    try save(social, "social-preview.png")
} catch {
    FileHandle.standardError.write(Data("Asset generation failed: \(error)\n".utf8))
    exit(1)
}
'''


def main() -> int:
    project_root = pathlib.Path(__file__).resolve().parent.parent
    with tempfile.TemporaryDirectory(prefix="pastlify-assets-") as tmp:
        work = pathlib.Path(tmp)
        source = work / "render_assets.swift"
        binary = work / "render_assets"
        source.write_text(SWIFT_SOURCE, encoding="utf-8")
        subprocess.run(
            ["swiftc", "-O", str(source), "-o", str(binary)],
            check=True,
        )
        subprocess.run([str(binary), str(project_root)], check=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
