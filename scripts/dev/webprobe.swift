import ApplicationServices
import AppKit
// Usage: webprobe <bundle-id> [enhanced]
let bid = CommandLine.arguments[1]
guard let app = NSRunningApplication.runningApplications(withBundleIdentifier: bid).first else { print("not running"); exit(1) }
let ax = AXUIElementCreateApplication(app.processIdentifier)
func attr(_ e: AXUIElement, _ n: String) -> (AnyObject?, AXError) { var v: AnyObject?; let r = AXUIElementCopyAttributeValue(e, n as CFString, &v); return (v, r) }
func pattr(_ e: AXUIElement, _ n: String, _ p: AnyObject) -> (AnyObject?, AXError) { var v: AnyObject?; let r = AXUIElementCopyParameterizedAttributeValue(e, n as CFString, p, &v); return (v, r) }
print("enhanced:", attr(ax, "AXEnhancedUserInterface").0 as Any, "manual:", attr(ax, "AXManualAccessibility").1.rawValue)
if CommandLine.arguments.count > 2 { print("set enhanced:", AXUIElementSetAttributeValue(ax, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue).rawValue); sleep(1) }
guard let win = attr(ax, "AXFocusedWindow").0 else { print("no window"); exit(1) }
var queue: [AXUIElement] = [win as! AXUIElement]; var web: AXUIElement?; var n = 0
while !queue.isEmpty && n < 400 { let e = queue.removeFirst(); n += 1
  if (attr(e, "AXRole").0 as? String) == "AXWebArea" { web = e; break }
  if let c = attr(e, "AXChildren").0 as? [AXUIElement] { queue += c } }
guard let w = web else { print("no web area after \(n)"); exit(1) }
var pos = CGPoint.zero, size = CGSize.zero
AXValueGetValue(attr(w, "AXPosition").0 as! AXValue, .cgPoint, &pos); AXValueGetValue(attr(w, "AXSize").0 as! AXValue, .cgSize, &size)
print("web frame", pos, size, "nodes", n)
var p = CGPoint(x: pos.x + 20, y: pos.y + 20)
let (m, e1) = pattr(w, "AXTextMarkerForPosition", AXValueCreate(.cgPoint, &p)!)
print("markerForPosition err", e1.rawValue, m != nil)
var r = CGRect(origin: pos, size: size)
print("startForBounds err", pattr(w, "AXStartTextMarkerForBounds", AXValueCreate(.cgRect, &r)!).1.rawValue)
let (whole, e2) = pattr(w, "AXTextMarkerRangeForUIElement", w)
print("rangeForElement err", e2.rawValue)
if let whole = whole { let (s, e3) = pattr(w, "AXStringForTextMarkerRange", whole); print("string err", e3.rawValue, "len", (s as? String)?.count ?? -1)
  let (b, e4) = pattr(w, "AXBoundsForTextMarkerRange", whole); print("bounds err", e4.rawValue, b != nil) }
let (m0, e5) = pattr(w, "AXTextMarkerForIndex", 0 as NSNumber); print("markerForIndex0 err", e5.rawValue)
if let m0 = m0 { print("indexForMarker", pattr(w, "AXIndexForTextMarker", m0).0 as Any) }
// Alignment check: does index i of the whole string match AXTextMarkerForIndex(i)?
if let whole = whole, let full = pattr(w, "AXStringForTextMarkerRange", whole).0 as? String {
  let u = Array(full.utf16)
  func sub(_ a: Int, _ b: Int) -> String? {
    guard let ma = pattr(w, "AXTextMarkerForIndex", a as NSNumber).0, let mb = pattr(w, "AXTextMarkerForIndex", b as NSNumber).0 else { return nil }
    let r = pattr(w, "AXTextMarkerRangeForUnorderedTextMarkers", [ma, mb] as CFArray).0
    return r.flatMap { pattr(w, "AXStringForTextMarkerRange", $0).0 as? String }
  }
  for a in stride(from: 0, to: max(u.count - 10, 1), by: max(u.count / 8, 1)) {
    let exp = String(utf16CodeUnits: Array(u[a..<min(a+10,u.count)]), count: min(10, u.count-a))
    let got = sub(a, a+10)
    // find offset of got in full near a
    var off = "?"
    if let g = got, let r = full.range(of: g) { off = String(full.utf16.distance(from: full.utf16.startIndex, to: r.lowerBound.samePosition(in: full.utf16)!) - a) }
    print("idx", a, "match", got == exp, "offset", off, "gotlen", got?.count ?? -1)
  }
  print("newlines", full.filter { $0 == "\n" }.count, "objrepl", full.filter { $0 == "\u{FFFC}" }.count)
}
