import CoreGraphics
import Foundation
// pscroll x y dyPixels steps : precise (trackpad-like) pixel scroll
let a = CommandLine.arguments
CGWarpMouseCursorPosition(CGPoint(x: Double(a[1])!, y: Double(a[2])!))
let dy = Int32(a[3])!, steps = Int(a[4])!, dx = a.count > 5 ? Int32(a[5])! : 0
for _ in 0..<steps {
    let e = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0)!
    e.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
    e.post(tap: .cghidEventTap)
    usleep(16000)
}
