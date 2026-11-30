import CoreGraphics
import Foundation
// key <keycode> [cmd] [opt] [shift]
let a = CommandLine.arguments
let code = CGKeyCode(Int(a[1])!)
var flags: CGEventFlags = []
if a.contains("cmd") { flags.insert(.maskCommand) }
if a.contains("opt") { flags.insert(.maskAlternate) }
if a.contains("shift") { flags.insert(.maskShift) }
for down in [true, false] {
    let e = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down)!
    e.flags = flags
    e.post(tap: .cghidEventTap)
    usleep(30000)
}
