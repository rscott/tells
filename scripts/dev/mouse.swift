import CoreGraphics
import Foundation
let a = CommandLine.arguments
let x = Double(a[1])!, y = Double(a[2])!
// Small path so global mouse-moved monitors see motion.
for i in 0...5 {
    let p = CGPoint(x: x - Double(5 - i) * 4, y: y)
    CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(20000)
}
