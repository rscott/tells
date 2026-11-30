import ApplicationServices
import AppKit
// findprobe <bundle> <needle>: report elements whose AXValue contains needle (no text printed)
let a = CommandLine.arguments
let app = NSRunningApplication.runningApplications(withBundleIdentifier: a[1]).first!
let ax = AXUIElementCreateApplication(app.processIdentifier)
func attr(_ e: AXUIElement, _ n: String) -> AnyObject? { var v: AnyObject?; AXUIElementCopyAttributeValue(e, n as CFString, &v); return v }
let win = attr(ax, "AXFocusedWindow") as! AXUIElement
var stack: [(AXUIElement, Int)] = [(win, 0)]; var n = 0
var roles: [String: Int] = [:]
while let (e, d) = stack.popLast(), n < 5000 { n += 1
  let role = attr(e, "AXRole") as? String ?? ""
  roles[role, default: 0] += 1
  let cand = ["AXValue","AXTitle","AXDescription","AXHelp"].compactMap { k in (attr(e, k) as? String).map { (k, $0) } }.first { $0.1.contains(a[2]) }
  if let (k, v) = cand { print("attr", k)
    var pos = CGPoint.zero; if let p = attr(e, "AXPosition") { AXValueGetValue(p as! AXValue, .cgPoint, &pos) }
    var r = CFRange(location: 0, length: 5); var out: AnyObject?
    let err = AXUIElementCopyParameterizedAttributeValue(e, "AXBoundsForRange" as CFString, AXValueCreate(.cfRange, &r)!, &out)
    var rect = CGRect.zero; if let o = out { AXValueGetValue(o as! AXValue, .cgRect, &rect) }
    print("HIT role", role, "sub", attr(e, "AXSubrole") as? String ?? "-", "len", v.count, "depth", d, "pos", pos, "bounds err", err.rawValue, rect, "focused", (attr(e, "AXFocused") as? Bool) ?? false)
  }
  if let c = attr(e, "AXChildren") as? [AXUIElement] { for x in c.reversed() { stack.append((x, d+1)) } }
}
print("nodes", n, roles.sorted { $0.value > $1.value }.prefix(12))
