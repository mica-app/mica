// Spike 1 quick check: play a real YouTube HLS master with AVPlayer in a full-size window kept
// behind the desktop (never visible, never focused) and report what AVPlayer picked.
// Usage: hls_check <master-url-or-file> <seconds> <maxHeight|0> <bufferSeconds> [audio]
import AppKit
import AVFoundation

setvbuf(stdout, nil, _IONBF, 0)
let a = CommandLine.arguments
let src = a[1]
let isLocal = !src.hasPrefix("http")
let url = isLocal ? URL(string: "mica-hls://local/master.m3u8")! : URL(string: src)!
// Serves a local (filtered) master through a custom scheme so AVPlayer accepts it; variants stay https.
final class Loader: NSObject, AVAssetResourceLoaderDelegate {
    let data: Data
    init(_ d: Data) { data = d }
    func resourceLoader(_ r: AVAssetResourceLoader, shouldWaitForLoadingOfRequestedResource req: AVAssetResourceLoadingRequest) -> Bool {
        if let info = req.contentInformationRequest { info.contentType = "public.m3u-playlist"; info.contentLength = Int64(data.count); info.isByteRangeAccessSupported = false }
        req.dataRequest?.respond(with: data); req.finishLoading(); return true
    }
}
let loader = isLocal ? Loader(try! Data(contentsOf: URL(fileURLWithPath: src))) : nil
let seconds = Double(a[2])!, maxH = Double(a[3])!, buf = Double(a[4])!
let audioOnly = a.count > 5 && a[5] == "audio"

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let frame = NSScreen.main!.frame
let win = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
win.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.desktopWindow)) - 1) // behind the desktop
win.ignoresMouseEvents = true
let view = NSView(frame: frame); view.wantsLayer = true; win.contentView = view

let asset = AVURLAsset(url: url)
if let l = loader { asset.resourceLoader.setDelegate(l, queue: DispatchQueue(label: "loader")) }
let item = AVPlayerItem(asset: asset)
item.preferredForwardBufferDuration = buf
if maxH > 0 { item.preferredMaximumResolution = CGSize(width: maxH * 16 / 9, height: maxH) }
let player = AVPlayer(playerItem: item)
player.isMuted = true
if !audioOnly {
    let layer = AVPlayerLayer(player: player); layer.frame = view.bounds; view.layer!.addSublayer(layer)
}
win.orderBack(nil)
player.play()

var stalls = 0
NotificationCenter.default.addObserver(forName: .AVPlayerItemPlaybackStalled, object: item, queue: .main) { _ in stalls += 1 }
var t = 0
Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { _ in
    t += 1
    if let e = item.error { print("error:", e); exit(1) }
    if t % 5 == 0 || Double(t) >= seconds {
        let ev = item.accessLog()?.events.last
        print(String(format: "t=%.0f pos=%.1f size=%.0fx%.0f indicated=%.0fk observed=%.0fk stalls=%d", Double(t), player.currentTime().seconds, item.presentationSize.width, item.presentationSize.height, (ev?.indicatedBitrate ?? 0)/1000, (ev?.observedBitrate ?? 0)/1000, stalls))
    }
    if Double(t) >= seconds { exit(0) }
}
app.run()
