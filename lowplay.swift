// Low-RAM video playback test for macOS.
// Usage: lowplay <file.mp4> <mode> [seconds]
//   mode = avplayer | layer | vt-nv12 | vt-bgra
//   avplayer : AVPlayer (baseline, what a normal app does)
//   layer    : compressed samples straight into AVSampleBufferDisplayLayer (OS decodes, OS buffers)
//   vt-*     : our own VTDecompressionSession, at most ~LOOKAHEAD of decoded frames in flight,
//              each decoded IOSurface handed to the display layer without a copy
// Prints "t=<seconds> frames=<n>" once a second so playback progress is visible.
import AppKit
import AVFoundation
import VideoToolbox

setvbuf(stdout, nil, _IONBF, 0)
let args = CommandLine.arguments
guard args.count >= 3 else { print("usage: lowplay <file> <mode> [seconds]"); exit(2) }
let url = URL(fileURLWithPath: args[1])
let mode = args[2]
let seconds = args.count > 3 ? Double(args[3])! : 20
let lookahead = 0.05 // seconds of decoded video allowed ahead of the clock (3 frames at 60fps)

let app = NSApplication.shared
app.setActivationPolicy(.accessory) // no Dock icon, never takes focus
let win = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 480, height: 270),
                   styleMask: [.titled], backing: .buffered, defer: false)
let view = NSView(frame: win.contentView!.bounds)
view.wantsLayer = true
win.contentView = view
win.orderFrontRegardless()

var frames = 0
var clock: () -> Double = { 0 }

func makeTimebase() -> CMTimebase {
    var tb: CMTimebase?
    CMTimebaseCreateWithSourceClock(allocator: kCFAllocatorDefault, sourceClock: CMClockGetHostTimeClock(), timebaseOut: &tb)
    return tb!
}

func openReader() -> AVAssetReaderTrackOutput {
    let asset = AVURLAsset(url: url)
    let sem = DispatchSemaphore(value: 0)
    var track: AVAssetTrack?
    asset.loadTracks(withMediaType: .video) { t, _ in track = t?.first; sem.signal() }
    sem.wait()
    guard let track else { print("error: no video track"); exit(1) }
    let reader = try! AVAssetReader(asset: asset)
    let out = AVAssetReaderTrackOutput(track: track, outputSettings: nil) // nil = compressed passthrough
    out.alwaysCopiesSampleData = false
    reader.add(out)
    guard reader.startReading() else { print("error:", reader.error as Any); exit(1) }
    objc_setAssociatedObject(out, "reader", reader, .OBJC_ASSOCIATION_RETAIN) // keep reader alive
    return out
}

switch mode {
case "avplayer":
    let player = AVPlayer(url: url)
    player.isMuted = true
    let l = AVPlayerLayer(player: player)
    l.frame = view.bounds
    view.layer!.addSublayer(l)
    player.play()
    clock = { player.currentTime().seconds }

case "layer":
    let display = AVSampleBufferDisplayLayer()
    display.frame = view.bounds
    view.layer!.addSublayer(display)
    let tb = makeTimebase()
    display.controlTimebase = tb
    clock = { CMTimebaseGetTime(tb).seconds }
    let out = openReader()
    var started = false
    display.requestMediaDataWhenReady(on: DispatchQueue(label: "feed")) {
        while display.isReadyForMoreMediaData {
            guard let sb = out.copyNextSampleBuffer() else { display.stopRequestingMediaData(); return }
            if !started {
                started = true
                CMTimebaseSetTime(tb, time: CMSampleBufferGetPresentationTimeStamp(sb))
                CMTimebaseSetRate(tb, rate: 1)
            }
            display.enqueue(sb)
            frames += 1
        }
    }

case "vt-nv12", "vt-bgra":
    let display = AVSampleBufferDisplayLayer()
    display.frame = view.bounds
    view.layer!.addSublayer(display)
    let tb = makeTimebase()
    display.controlTimebase = tb
    clock = { CMTimebaseGetTime(tb).seconds }
    let pixfmt = mode == "vt-nv12" ? kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange : kCVPixelFormatType_32BGRA

    DispatchQueue(label: "decode").async {
        let out = openReader()
        var firstOpt = out.copyNextSampleBuffer()
        while let f = firstOpt, CMSampleBufferGetNumSamples(f) == 0 { firstOpt = out.copyNextSampleBuffer() } // skip empty marker buffers
        print("first:", firstOpt.map { "\(CMSampleBufferGetNumSamples($0)) fd=\(CMSampleBufferGetFormatDescription($0) != nil)" } ?? "nil")
        guard let first = firstOpt,
              let desc = CMSampleBufferGetFormatDescription(first) else { print("error: empty"); exit(1) }
        let attrs: [CFString: Any] = [
            kCVPixelBufferPixelFormatTypeKey: pixfmt,
            kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary, // GPU-shareable, no copy to display
        ]
        let spec: [CFString: Any] = [kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: true]
        var session: VTDecompressionSession?
        let st = VTDecompressionSessionCreate(allocator: nil, formatDescription: desc, decoderSpecification: spec as CFDictionary,
                                              imageBufferAttributes: attrs as CFDictionary, outputCallback: nil, decompressionSessionOut: &session)
        guard st == noErr, let session else { print("error: VT create \(st)"); exit(1) }
        VTSessionSetProperty(session, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue)

        let enqueueQ = DispatchQueue(label: "enqueue")
        var lastPTS = -1.0
        var started = false
        // Async + temporal processing = frames come out in display order (B-frames reordered by VT).
        let flags: VTDecodeFrameFlags = [._EnableAsynchronousDecompression, ._EnableTemporalProcessing]
        func decode(_ sb: CMSampleBuffer) {
            VTDecompressionSessionDecodeFrame(session, sampleBuffer: sb, flags: flags, infoFlagsOut: nil) { status, _, image, pts, dur in
                guard status == noErr, let image else { return }
                var fd: CMVideoFormatDescription?
                CMVideoFormatDescriptionCreateForImageBuffer(allocator: nil, imageBuffer: image, formatDescriptionOut: &fd)
                var timing = CMSampleTimingInfo(duration: dur, presentationTimeStamp: pts, decodeTimeStamp: .invalid)
                var out: CMSampleBuffer?
                CMSampleBufferCreateReadyWithImageBuffer(allocator: nil, imageBuffer: image, formatDescription: fd!,
                                                         sampleTiming: &timing, sampleBufferOut: &out)
                enqueueQ.async {
                    if !started {
                        started = true
                        CMTimebaseSetTime(tb, time: pts)
                        CMTimebaseSetRate(tb, rate: 1)
                    }
                    display.enqueue(out!)
                    lastPTS = pts.seconds
                    frames += 1
                }
            }
        }
        decode(first)
        while let sb = out.copyNextSampleBuffer() {
            // Pace: don't run more than `lookahead` ahead of what is on screen.
            while started && lastPTS - CMTimebaseGetTime(tb).seconds > lookahead { usleep(2000) }
            decode(sb)
        }
        VTDecompressionSessionWaitForAsynchronousFrames(session)
    }

default:
    print("unknown mode \(mode)"); exit(2)
}

var ticks = 0
Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { _ in
    ticks += 1
    print("t=\(String(format: "%.1f", clock())) frames=\(frames)")
    if Double(ticks) >= seconds { exit(0) }
}
app.run()
