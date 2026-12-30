// Renders the macOS app-icon tile (824pt body on a 1024 canvas, continuous
// corners) as a white-on-transparent PNG mask, supersampled for clean edges.
// usage: swift mask.swift <out.png> <scale>
import AppKit
import SwiftUI

let args = CommandLine.arguments
let out = args.count > 1 ? args[1] : "mask.png"
let scale = args.count > 2 ? Double(args[2])! : 4.0
let S = Int(1024 * scale)
let ctx = CGContext(data: nil, width: S, height: S, bitsPerComponent: 8, bytesPerRow: 0,
                    space: CGColorSpaceCreateDeviceRGB(),
                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
ctx.clear(CGRect(x: 0, y: 0, width: S, height: S))
let rect = CGRect(x: 100 * scale, y: 100 * scale, width: 824 * scale, height: 824 * scale)
let path = RoundedRectangle(cornerRadius: 185.4 * scale, style: .continuous).path(in: rect).cgPath
ctx.setFillColor(CGColor(red: 1, green: 1, blue: 1, alpha: 1))
ctx.addPath(path)
ctx.fillPath()
let data = NSBitmapImageRep(cgImage: ctx.makeImage()!).representation(using: .png, properties: [:])!
try! data.write(to: URL(fileURLWithPath: out))
print("mask \(S)x\(S) -> \(out)")
