// Draws the Jury Replay icon and writes it at the sizes the packages need.
// Run from the repository root:  swift packaging/make-icons.swift
//
// Output: packaging/icons/icon-{16,32,64,128,256,512,1024}.png (bundle
// icons), packaging/icons/jury-replay.ico (Windows installer and app) and
// crates/app/assets/icon-64.rgba (the window icon, raw
// RGBA, so the app needs no image decoder).

import AppKit
import CoreGraphics
import Foundation

let amber = CGColor(red: 240 / 255, green: 168 / 255, blue: 30 / 255, alpha: 1)
let red = CGColor(red: 224 / 255, green: 49 / 255, blue: 49 / 255, alpha: 1)
let white = CGColor(red: 0.95, green: 0.95, blue: 0.96, alpha: 1)

func draw(_ ctx: CGContext, _ s: CGFloat) {
    // Body on Apple's icon grid: 824 of 1024, corner radius 185.
    let inset = s * 100 / 1024
    let body = CGRect(x: inset, y: inset, width: s - 2 * inset, height: s - 2 * inset)
    let path = CGPath(roundedRect: body, cornerWidth: s * 185 / 1024, cornerHeight: s * 185 / 1024, transform: nil)
    ctx.saveGState()
    ctx.addPath(path)
    ctx.clip()
    let grad = CGGradient(
        colorsSpace: CGColorSpaceCreateDeviceRGB(),
        colors: [CGColor(red: 0.17, green: 0.17, blue: 0.20, alpha: 1), CGColor(red: 0.07, green: 0.07, blue: 0.08, alpha: 1)] as CFArray,
        locations: [0, 1])!
    ctx.drawLinearGradient(grad, start: CGPoint(x: 0, y: s), end: CGPoint(x: 0, y: 0), options: [])
    ctx.restoreGState()

    // Replay arrow: an arc going counter-clockwise from the top, with a head.
    let c = CGPoint(x: s / 2, y: s / 2)
    let r = s * 0.27
    let w = s * 0.075
    let start = CGFloat.pi * 0.62 // open end (top left)
    let end = CGFloat.pi * 0.62 + CGFloat.pi * 1.62 // arrow head (top right)
    ctx.setStrokeColor(amber)
    ctx.setLineWidth(w)
    ctx.setLineCap(.round)
    ctx.addArc(center: c, radius: r, startAngle: start, endAngle: end, clockwise: false)
    ctx.strokePath()
    // Arrow head at the arc's end (top right), pointing on counter-clockwise:
    // the arrow runs back in time.
    let tip = CGPoint(x: c.x + r * cos(end), y: c.y + r * sin(end))
    let tangent = CGPoint(x: -sin(end), y: cos(end)) // counter-clockwise direction
    let normal = CGPoint(x: cos(end), y: sin(end))
    let len = s * 0.15
    let half = s * 0.10
    let head = CGMutablePath()
    head.move(to: CGPoint(x: tip.x + tangent.x * len * 0.75, y: tip.y + tangent.y * len * 0.75))
    head.addLine(to: CGPoint(x: tip.x - tangent.x * len * 0.25 + normal.x * half, y: tip.y - tangent.y * len * 0.25 + normal.y * half))
    head.addLine(to: CGPoint(x: tip.x - tangent.x * len * 0.25 - normal.x * half, y: tip.y - tangent.y * len * 0.25 - normal.y * half))
    head.closeSubpath()
    ctx.setFillColor(amber)
    ctx.addPath(head)
    ctx.fillPath()

    // Play triangle in the middle.
    let t = s * 0.15
    let tri = CGMutablePath()
    tri.move(to: CGPoint(x: c.x - t * 0.45, y: c.y + t * 0.75))
    tri.addLine(to: CGPoint(x: c.x + t * 0.85, y: c.y))
    tri.addLine(to: CGPoint(x: c.x - t * 0.45, y: c.y - t * 0.75))
    tri.closeSubpath()
    ctx.setFillColor(white)
    ctx.addPath(tri)
    ctx.fillPath()

    // Small red "recording" dot, top left.
    let d = s * 0.075
    ctx.setFillColor(red)
    ctx.fillEllipse(in: CGRect(x: inset + s * 0.11, y: s - inset - s * 0.11 - d, width: d, height: d))
}

func render(_ size: Int) -> CGContext {
    let ctx = CGContext(
        data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: size * 4,
        space: CGColorSpace(name: CGColorSpace.sRGB)!,
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    ctx.interpolationQuality = .high
    draw(ctx, CGFloat(size))
    return ctx
}

let fm = FileManager.default
try fm.createDirectory(atPath: "packaging/icons", withIntermediateDirectories: true)
try fm.createDirectory(atPath: "crates/app/assets", withIntermediateDirectories: true)
for size in [16, 32, 64, 128, 256, 512, 1024] {
    let img = render(size).makeImage()!
    let rep = NSBitmapImageRep(cgImage: img)
    try rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: "packaging/icons/icon-\(size).png"))
}

// Windows icon file: an ICO holding PNG images (fine since Windows Vista).
var pngs: [(Int, Data)] = []
for size in [16, 32, 48, 64, 128, 256] {
    let rep = NSBitmapImageRep(cgImage: render(size).makeImage()!)
    pngs.append((size, rep.representation(using: .png, properties: [:])!))
}
var ico = Data()
func le16(_ v: Int) { ico.append(contentsOf: [UInt8(v & 0xff), UInt8((v >> 8) & 0xff)]) }
func le32(_ v: Int) { le16(v & 0xffff); le16((v >> 16) & 0xffff) }
le16(0); le16(1); le16(pngs.count)
var offset = 6 + 16 * pngs.count
for (size, png) in pngs {
    ico.append(UInt8(size >= 256 ? 0 : size)); ico.append(UInt8(size >= 256 ? 0 : size))
    ico.append(0); ico.append(0) // no palette, reserved
    le16(1); le16(32) // planes, bits per pixel
    le32(png.count); le32(offset)
    offset += png.count
}
for (_, png) in pngs { ico.append(png) }
try ico.write(to: URL(fileURLWithPath: "packaging/icons/jury-replay.ico"))

// Window icon: straight (not premultiplied) RGBA, rows top to bottom.
let ctx = render(64)
let px = ctx.data!.bindMemory(to: UInt8.self, capacity: 64 * 64 * 4)
var out = [UInt8](repeating: 0, count: 64 * 64 * 4)
for i in 0..<(64 * 64) {
    let a = px[i * 4 + 3]
    for k in 0..<3 {
        let v = a == 0 ? 0 : min(255, Int(px[i * 4 + k]) * 255 / Int(a))
        out[i * 4 + k] = UInt8(v)
    }
    out[i * 4 + 3] = a
}
try Data(out).write(to: URL(fileURLWithPath: "crates/app/assets/icon-64.rgba"))
print("icons written")
