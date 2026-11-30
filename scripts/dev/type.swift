import CoreGraphics
import Foundation
for ch in CommandLine.arguments[1].utf16 {
    var c = ch
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: down)!
        e.keyboardSetUnicodeString(stringLength: 1, unicodeString: &c)
        e.post(tap: .cghidEventTap)
    }
    usleep(30000)
}
