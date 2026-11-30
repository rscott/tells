import AppKit
import Foundation
import SafariServices

/// The Mac Safari extension's native handler. It runs in Safari's sandbox,
/// where the rules, models and settings can't be read, so each message goes
/// on, unchanged, to the Tells app over its socket in the app group's
/// container, and the app's reply comes back (`crates/tells/src/safari_host.rs`;
/// the same requests and replies as Chrome's tells-host). Page text is only
/// passed along: nothing is kept or logged here.
final class SafariWebExtensionHandler: NSObject, NSExtensionRequestHandling {
    static let group = "8AW7TM7B82.com.rscott.tells"

    func beginRequest(with context: NSExtensionContext) {
        let item = context.inputItems.first as? NSExtensionItem
        let message: [String: Any]
        if #available(macOS 14.0, *) {
            message = item?.userInfo?[SFExtensionMessageKey] as? [String: Any] ?? [:]
        } else {
            message = item?.userInfo?["message"] as? [String: Any] ?? [:]
        }
        // The popup's "Open Tells" button.
        if message["openApp"] != nil {
            return reply(context, ["opened": Self.openTells()])
        }
        DispatchQueue.global(qos: .userInitiated).async {
            self.reply(context, Self.ask(message))
        }
    }

    private func reply(_ context: NSExtensionContext, _ body: [String: Any]) {
        let response = NSExtensionItem()
        if #available(macOS 14.0, *) {
            response.userInfo = [SFExtensionMessageKey: body]
        } else {
            response.userInfo = ["message": body]
        }
        context.completeRequest(returningItems: [response], completionHandler: nil)
    }

    /// Tells.app, three folders up from Contents/PlugIns/TellsSafari.appex.
    static func openTells() -> Bool {
        let app = Bundle.main.bundleURL
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        guard app.pathExtension == "app" else { return false }
        let cfg = NSWorkspace.OpenConfiguration()
        cfg.activates = false
        NSWorkspace.shared.openApplication(at: app, configuration: cfg, completionHandler: nil)
        return true
    }

    /// One message to the app and its reply; {"error": ...} when the app
    /// isn't running or doesn't answer.
    static func ask(_ message: [String: Any]) -> [String: Any] {
        let unreachable: [String: Any] = ["error": "unreachable", "canOpen": true]
        guard
            let dir = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group),
            let body = try? JSONSerialization.data(withJSONObject: message)
        else { return ["error": "no app group"] }
        let path = dir.appendingPathComponent("tells.sock").path
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { return unreachable }
        defer { close(fd) }
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let bytes = Array(path.utf8)
        guard bytes.count < MemoryLayout.size(ofValue: addr.sun_path) else { return ["error": "socket path too long"] }
        withUnsafeMutableBytes(of: &addr.sun_path) { p in
            p.copyBytes(from: bytes)
            p[bytes.count] = 0
        }
        let len = socklen_t(MemoryLayout<sockaddr_un>.size)
        let ok = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, len) }
        }
        guard ok == 0 else { return unreachable }
        // The app answers a page in well under a second; give the first
        // one (loading the model) more.
        var tv = timeval(tv_sec: 20, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
        var n = UInt32(body.count)
        var frame = Data(bytes: &n, count: 4)
        frame.append(body)
        guard writeAll(fd, frame) else { return unreachable }
        guard let head = readExactly(fd, 4) else { return unreachable }
        let size = head.withUnsafeBytes { $0.loadUnaligned(as: UInt32.self) }
        guard size <= 32 << 20, let data = readExactly(fd, Int(size)),
              let reply = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return ["error": "bad reply"] }
        return reply
    }

    private static func writeAll(_ fd: Int32, _ data: Data) -> Bool {
        data.withUnsafeBytes { raw -> Bool in
            var off = 0
            while off < raw.count {
                let w = write(fd, raw.baseAddress! + off, raw.count - off)
                if w <= 0 { return false }
                off += w
            }
            return true
        }
    }

    private static func readExactly(_ fd: Int32, _ count: Int) -> Data? {
        var out = Data(count: count)
        var off = 0
        let ok = out.withUnsafeMutableBytes { raw -> Bool in
            while off < count {
                let r = read(fd, raw.baseAddress! + off, count - off)
                if r <= 0 { return false }
                off += r
            }
            return true
        }
        return ok ? out : nil
    }
}
