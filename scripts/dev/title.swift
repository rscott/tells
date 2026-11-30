import ApplicationServices
import AppKit
let app = NSRunningApplication.runningApplications(withBundleIdentifier: CommandLine.arguments[1]).first!
let ax = AXUIElementCreateApplication(app.processIdentifier)
var w: AnyObject?; AXUIElementCopyAttributeValue(ax, "AXFocusedWindow" as CFString, &w)
var t: AnyObject?; AXUIElementCopyAttributeValue(w as! AXUIElement, "AXTitle" as CFString, &t)
print(t as Any)
