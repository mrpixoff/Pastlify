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
  demo-en.png          840x460   English caret-menu preview
  demo-ru.png          840x460   Russian caret-menu preview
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

// NOTE(AI): menu rows need a single clipped line, not the wrapping behaviour of
// drawText; otherwise a long clipboard title can bleed into the time column.
func drawTextLine(_ string: String, _ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat,
                  _ H: CGFloat, font: NSFont, color: NSColor, align: NSTextAlignment = .left) {
    let paragraph = NSMutableParagraphStyle()
    paragraph.alignment = align
    paragraph.lineBreakMode = .byTruncatingTail
    paragraph.maximumLineHeight = font.pointSize * 1.2
    let attributes: [NSAttributedString.Key: Any] = [
        .font: font,
        .foregroundColor: color,
        .paragraphStyle: paragraph,
    ]
    NSAttributedString(string: string, attributes: attributes)
        .draw(with: box(x, y, w, h, H),
              options: [.usesLineFragmentOrigin, .truncatesLastVisibleLine], context: nil)
}

// NOTE(AI): draw the typed line with CoreText and return its real width so the
// caret lands at the actual insertion point and the menu sits immediately beside it.
@discardableResult
func drawMeasuredText(_ string: String, _ x: CGFloat, _ y: CGFloat, _ H: CGFloat,
                      font: NSFont, color: NSColor) -> CGFloat {
    guard let context = NSGraphicsContext.current else { return 0 }
    let attributes: [CFString: Any] = [
        kCTFontAttributeName: font as CTFont,
        kCTForegroundColorAttributeName: color.cgColor,
    ]
    let attributed = CFAttributedStringCreate(kCFAllocatorDefault, string as CFString, attributes as CFDictionary)!
    let line = CTLineCreateWithAttributedString(attributed)
    var ascent: CGFloat = 0
    var descent: CGFloat = 0
    var leading: CGFloat = 0
    let width = CGFloat(CTLineGetTypographicBounds(line, &ascent, &descent, &leading))
    let baselineTop = y + font.capHeight
    context.cgContext.textPosition = CGPoint(x: x, y: H - baselineTop)
    CTLineDraw(line, context.cgContext)
    return width
}

func drawPin(_ x: CGFloat, _ y: CGFloat, _ H: CGFloat, _ color: NSColor) {
    let cg = NSGraphicsContext.current!.cgContext
    color.setFill()
    color.setStroke()
    NSBezierPath(ovalIn: box(x + 3, y, 8, 8, H)).fill()

    let stem = NSBezierPath()
    stem.lineWidth = 1.5
    stem.lineCapStyle = .round
    stem.move(to: NSPoint(x: x + 7, y: H - y - 8))
    stem.line(to: NSPoint(x: x + 13, y: H - y - 17))
    stem.stroke()

    let base = NSBezierPath()
    base.lineWidth = 1.8
    base.lineCapStyle = .round
    base.move(to: NSPoint(x: x + 9, y: H - y - 14))
    base.line(to: NSPoint(x: x + 17, y: H - y - 14))
    base.stroke()
    _ = cg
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

// NOTE(AI): a static frame from the caret-menu animation. The menu is drawn as a
// dark AppKit-style NSMenu: two pinned rows, a separator, six numbered history
// items, one blue-selected item and a tooltip with the full clipboard text.
func drawCaretDemo(_ context: NSGraphicsContext, _ W: CGFloat, _ H: CGFloat, ru: Bool) {
    paintBackground(context, W, H, glow: CGPoint(x: W - 90, y: 120))
    let cg = context.cgContext

    // Editor / Notes window.
    cg.saveGState()
    cg.setShadow(offset: CGSize(width: 0, height: -18), blur: 30,
                 color: rgb(0x000000, 0.44).cgColor)
    fillRound(18, 24, W - 36, H - 48, 16, H, rgb(0x222226))
    cg.restoreGState()
    strokeRound(18, 24, W - 36, H - 48, 16, H, cardEdge)

    fillRound(18, 24, W - 36, 48, 16, H, rgb(0x2C2C31))
    fillRect(18, 60, W - 36, 12, H, rgb(0x2C2C31))
    fillRect(18, 72, W - 36, 1, H, cardEdge.withAlphaComponent(0.75))

    fillRound(42, 41, 10, 10, 5, H, rgb(0xFF5F57))
    fillRound(60, 41, 10, 10, 5, H, rgb(0xFEBC2E))
    fillRound(78, 41, 10, 10, 5, H, rgb(0x28C840))
    drawTextLine(ru ? "Заметки" : "Notes", 280, 38, 280, 20, H,
                 font: NSFont.systemFont(ofSize: 12, weight: .semibold),
                 color: secondaryText, align: .center)
    pill(638, 40, H, ru ? "Cmd+V удержан" : "Cmd+V held",
         fill: blue.withAlphaComponent(0.16), text: blue,
         font: NSFont.boldSystemFont(ofSize: 9))

    let replyFont = NSFont.systemFont(ofSize: 13, weight: .regular)
    let reply = ru ? "Ответ: заметки о бета-релизе " : "Reply: notes for the beta release "
    let replyWidth = drawMeasuredText(reply, 54, 188, H, font: replyFont, color: rgb(0xD1D1D6))
    let caretX = min(54 + replyWidth + 2, 318)

    let menuW: CGFloat = 496
    let menuH: CGFloat = 284
    let menuX = min(caretX + 12, W - menuW - 28)
    let menuY: CGFloat = 132
    let rowX = menuX + 12
    let rowW = menuW - 24

    drawTextLine(ru ? "Заметки о бета-релизе" : "Release checklist",
                 54, 98, 380, 28, H,
                 font: NSFont.boldSystemFont(ofSize: 18), color: primaryText)
    // NOTE(AI): the menu starts at y=132, so these two lines are clipped to the
    // visible editor area instead of disappearing behind the opaque menu panel.
    let editorLineW = max(menuX - 76, 120)
    drawTextLine(ru ? "— проверить позицию меню у каретки" : "— confirm caret menu position",
                 54, 134, editorLineW, 20, H,
                 font: NSFont.systemFont(ofSize: 13), color: secondaryText)
    drawTextLine(ru ? "— проверить закреплённые сниппеты" : "— verify pinned snippets and history",
                 54, 160, editorLineW, 20, H,
                 font: NSFont.systemFont(ofSize: 13), color: secondaryText)

    cg.saveGState()
    cg.setShadow(offset: CGSize(width: 0, height: -12), blur: 26,
                 color: rgb(0x000000, 0.50).cgColor)
    fillRound(menuX, menuY, menuW, menuH, 14, H, rgb(0x2C2C31))
    cg.restoreGState()
    strokeRound(menuX, menuY, menuW, menuH, 14, H, cardEdge.withAlphaComponent(0.85))
    fillRect(menuX + 14, menuY + 1, menuW - 28, 1, H, primaryText.withAlphaComponent(0.05))

    // Pinned snippets above the separator.
    fillRound(rowX, 142, rowW, 32, 7, H, rgb(0x3A3A40).withAlphaComponent(0.48))
    drawPin(menuX + 20, 150, H, blue)
    drawTextLine("alex@example.com", menuX + 44, 148, 268, 20, H,
                 font: NSFont.systemFont(ofSize: 12, weight: .medium), color: primaryText)
    drawTextLine("PIN 1", menuX + menuW - 70, 149, 56, 16, H,
                 font: NSFont.boldSystemFont(ofSize: 9), color: secondaryText, align: .right)

    fillRound(rowX, 174, rowW, 32, 7, H, rgb(0x3A3A40).withAlphaComponent(0.48))
    drawPin(menuX + 20, 182, H, blue)
    drawTextLine("git status --short", menuX + 44, 180, 268, 20, H,
                 font: NSFont.systemFont(ofSize: 12, weight: .medium), color: primaryText)
    drawTextLine("PIN 2", menuX + menuW - 70, 181, 56, 16, H,
                 font: NSFont.boldSystemFont(ofSize: 9), color: secondaryText, align: .right)

    fillRect(rowX, 214, rowW, 1, H, cardEdge.withAlphaComponent(0.85))
    drawTextLine(ru ? "ИСТОРИЯ" : "HISTORY", menuX + 22, 219, 120, 14, H,
                 font: NSFont.boldSystemFont(ofSize: 9), color: secondaryText)
    drawTextLine("1–9", menuX + menuW - 72, 219, 56, 14, H,
                 font: NSFont.boldSystemFont(ofSize: 9), color: secondaryText, align: .right)

    let history: [(String, String)] = ru ? [
        ("let status = clipboard.latest()", "12:41"),
        ("cargo test --release", "12:38"),
        ("https://github.com/mrpixoff/Pastlify", "12:35"),
        ("Заметки о бета-релизе", "12:29"),
        ("git log --oneline -5", "12:21"),
        ("plan@pastlify.app", "12:14"),
    ] : [
        ("let status = clipboard.latest()", "12:41"),
        ("cargo test --release", "12:38"),
        ("https://github.com/mrpixoff/Pastlify", "12:35"),
        ("Notes for the beta release", "12:29"),
        ("git log --oneline -5", "12:21"),
        ("meeting@pastlify.app", "12:14"),
    ]

    for (index, entry) in history.enumerated() {
        let rowY: CGFloat = 236 + CGFloat(index) * 28
        let selected = index == 3
        if selected {
            fillRound(rowX, rowY, rowW, 28, 7, H, blue)
        }
        fillRound(menuX + 20, rowY + 5, 18, 18, 5, H,
                  primaryText.withAlphaComponent(selected ? 0.22 : 0.07))
        drawTextLine("\(index + 1)", menuX + 20, rowY + 5, 18, 18, H,
                     font: NSFont.boldSystemFont(ofSize: 11),
                     color: selected ? primaryText : secondaryText, align: .center)
        drawTextLine(entry.0, menuX + 46, rowY + 5, menuW - 126, 19, H,
                     font: NSFont.systemFont(ofSize: 12, weight: selected ? .medium : .regular),
                     color: selected ? primaryText : rgb(0xD1D1D6))
        drawTextLine(entry.1, menuX + menuW - 72, rowY + 6, 56, 16, H,
                     font: NSFont.systemFont(ofSize: 10),
                     color: selected ? primaryText.withAlphaComponent(0.78) : secondaryText,
                     align: .right)
    }

    // Tooltip points at the active history row.
    let tipX: CGFloat = 42
    let tipY: CGFloat = 298
    let tipW: CGFloat = 226
    let tipH: CGFloat = 58
    let arrow = NSBezierPath()
    arrow.move(to: NSPoint(x: tipX + tipW - 3, y: H - (tipY + 10)))
    arrow.line(to: NSPoint(x: menuX, y: H - (menuY + 202)))
    arrow.line(to: NSPoint(x: tipX + tipW - 3, y: H - (tipY + tipH - 10)))
    arrow.close()
    rgb(0x1E1E20).setFill()
    arrow.fill()

    cg.saveGState()
    cg.setShadow(offset: CGSize(width: 0, height: -8), blur: 18,
                 color: rgb(0x000000, 0.42).cgColor)
    fillRound(tipX, tipY, tipW, tipH, 10, H, rgb(0x1E1E20))
    cg.restoreGState()
    strokeRound(tipX, tipY, tipW, tipH, 10, H, cardEdge)
    drawTextLine(ru ? "Заметки о бета-релизе" : "Notes for the beta release",
                 tipX + 14, tipY + 8, tipW - 28, 18, H,
                 font: NSFont.boldSystemFont(ofSize: 11), color: primaryText)
    drawTextLine(ru ? "Скопировано 12:29 · нажмите 4" : "Copied 12:29 · press 4 to paste",
                 tipX + 14, tipY + 30, tipW - 28, 16, H,
                 font: NSFont.systemFont(ofSize: 9), color: secondaryText)

    // Static blink frame: a soft blue caret immediately beside the menu anchor.
    cg.saveGState()
    cg.setShadow(offset: CGSize(width: 0, height: 0), blur: 5,
                 color: blue.withAlphaComponent(0.70).cgColor)
    fillRect(caretX, 184, 2, 20, H, blue)
    cg.restoreGState()

    drawTextLine(ru ? "1–9 вставка · ↑↓ выбор · Esc закрыть"
                    : "1–9 paste · ↑↓ navigate · Esc dismiss",
                 54, 410, max(menuX - 72, 130), 18, H,
                 font: NSFont.systemFont(ofSize: 10), color: secondaryText)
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

    func caretDemo(ru: Bool) -> NSBitmapImageRep {
        canvas(840, 460) { context, W, H in
            drawCaretDemo(context, W, H, ru: ru)
        }
    }
    try save(caretDemo(ru: false), "demo-en.png")
    try save(caretDemo(ru: true), "demo-ru.png")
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
