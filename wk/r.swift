import Cocoa
import WebKit
final class R: NSObject, WKNavigationDelegate {
    var web: WKWebView!; let u: URL; let w: Double
    init(_ u: URL, _ w: Double) { self.u = u; self.w = w }
    func start() {
        let cfg = WKWebViewConfiguration(); cfg.mediaTypesRequiringUserActionForPlayback = []
        web = WKWebView(frame: NSRect(x:0,y:0,width:640,height:480), configuration: cfg)
        web.navigationDelegate = self
        let win = NSWindow(contentRect: web.frame, styleMask: [.titled], backing: .buffered, defer: false)
        win.contentView = web; win.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true); web.load(URLRequest(url: u))
    }
    func webView(_ wv: WKWebView, didFinish n: WKNavigation!) {
        DispatchQueue.main.asyncAfter(deadline: .now()+w) {
            wv.evaluateJavaScript("document.getElementById('log').textContent") { r,e in
                print(e.map{"FEHLER: \($0)"} ?? (r as? String ?? "?")); exit(0) }
        }
    }
}
let a = CommandLine.arguments
guard a.count >= 3, let u = URL(string: a[1]), let w = Double(a[2]) else { exit(1) }
let app = NSApplication.shared; let r = R(u,w); r.start()
DispatchQueue.main.asyncAfter(deadline: .now()+w+15) { exit(2) }
app.run()
