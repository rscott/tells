import ApplicationServices
import AppKit
let bid = CommandLine.arguments[1]
let secs = Double(CommandLine.arguments[2]) ?? 8
let app = NSRunningApplication.runningApplications(withBundleIdentifier: bid).first!
let pid = app.processIdentifier
let ax = AXUIElementCreateApplication(pid)
var counts: [String: Int] = [:]
let cb: AXObserverCallback = { _, _, name, _ in
  let n = name as String
  let ptr = UnsafeMutablePointer<[String: Int]>(bitPattern: 0) // unused
  _ = ptr
  NotificationCenter.default.post(name: .init("ax"), object: n)
}
NotificationCenter.default.addObserver(forName: .init("ax"), object: nil, queue: nil) { n in counts[n.object as! String, default: 0] += 1 }
var obs: AXObserver?
AXObserverCreate(pid, cb, &obs)
let names = ["AXValueChanged","AXLayoutChanged","AXLayoutComplete","AXLoadComplete","AXLiveRegionChanged","AXCreated","AXUIElementDestroyed","AXSelectedChildrenChanged","AXSelectedTextChanged","AXChildrenChanged","AXRowCountChanged","AXFocusedUIElementChanged","AXTitleChanged","AXBoundsChanged","AXMoved","AXResized","AXAutocorrectionOccurred","AXTextChanged","AXSelectedRowsChanged","AXExpandedChanged","AXElementBusyChanged","AXInvalidStatusChanged","AXCurrentStateChanged","AXAnnouncementRequested"]
var webArea: AXUIElement?
func attr(_ e: AXUIElement, _ n: String) -> AnyObject? { var v: AnyObject?; AXUIElementCopyAttributeValue(e, n as CFString, &v); return v }
if let win = attr(ax, "AXFocusedWindow") { var st = [win as! AXUIElement]; while let e = st.popLast() { if (attr(e, "AXRole") as? String) == "AXWebArea" { webArea = e; break }; if let c = attr(e, "AXChildren") as? [AXUIElement] { st += c } } }
var ok: [String] = []
for n in names {
  let r1 = AXObserverAddNotification(obs!, ax, n as CFString, nil)
  var r2 = AXError.failure
  if let w = webArea { r2 = AXObserverAddNotification(obs!, w, n as CFString, nil) }
  if r1 == .success || r2 == .success { ok.append(n) }
}
print("registered", ok.count, "web area", webArea != nil)
CFRunLoopAddSource(CFRunLoopGetCurrent(), AXObserverGetRunLoopSource(obs!), .defaultMode)
CFRunLoopRunInMode(.defaultMode, secs, false)
print(counts.sorted { $0.value > $1.value })
