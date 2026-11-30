import ApplicationServices
import AppKit
let a = CommandLine.arguments
let app = NSRunningApplication.runningApplications(withBundleIdentifier: a[1]).first!
let ax = AXUIElementCreateApplication(app.processIdentifier)
print(AXUIElementSetAttributeValue(ax, a[2] as CFString, (a[3] == "1" ? kCFBooleanTrue : kCFBooleanFalse)!).rawValue)
