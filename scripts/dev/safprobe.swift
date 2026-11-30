import ApplicationServices
import AppKit
let app = NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.Safari").first!
let ax = AXUIElementCreateApplication(app.processIdentifier)
func attr(_ e: AXUIElement, _ n: String) -> AnyObject? { var v: AnyObject?; AXUIElementCopyAttributeValue(e, n as CFString, &v); return v }
func bounds(_ e: AXUIElement, _ a: Int, _ l: Int) -> CGRect? { var r = CFRange(location: a, length: l); var out: AnyObject?
  guard AXUIElementCopyParameterizedAttributeValue(e, "AXBoundsForRange" as CFString, AXValueCreate(.cfRange, &r)!, &out) == .success, let o = out else { return nil }
  var rect = CGRect.zero; AXValueGetValue(o as! AXValue, .cgRect, &rect); return rect }
let win = attr(ax, "AXFocusedWindow") as! AXUIElement
var stack: [AXUIElement] = [win]; var k = 0
while let e = stack.popLast() {
  if (attr(e, "AXRole") as? String) == "AXStaticText", let v = attr(e, "AXValue") as? String, k < 14 { k += 1
    var pos = CGPoint.zero; AXValueGetValue(attr(e, "AXPosition") as! AXValue, .cgPoint, &pos)
    var sz = CGSize.zero; AXValueGetValue(attr(e, "AXSize") as! AXValue, .cgSize, &sz)
    print("len", v.count, "pos", pos, "size", sz, "b(0,3)", bounds(e, 0, 3) as Any, "b(end-3,3)", bounds(e, max(v.utf16.count-3,0), 3) as Any)
  }
  if let c = attr(e, "AXChildren") as? [AXUIElement] { stack += c.reversed() }
}
