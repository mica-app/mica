// A small C interface over Apple's on-device SpeechAnalyzer (macOS 26 and later), for
// captions made on this Mac. Built into a static library by build.rs. Speech is linked
// weakly and every call checks `#available`, so older systems load the app and only find
// "not supported". The sound given in comes from the film's own audio file, never the
// microphone or system audio, and Speech asks for no permission for this.

import AVFoundation
import Foundation
import Speech

public typealias MicaWordCallback = @convention(c) (
    UnsafeMutableRawPointer?, Int64, Int64, UnsafePointer<CChar>?, Int32
) -> Void

private func blocking<T>(_ body: @escaping @Sendable () async -> T) -> T {
    let sem = DispatchSemaphore(value: 0)
    let box = Box<T>()
    Task.detached {
        box.value = await body()
        sem.signal()
    }
    sem.wait()
    return box.value!
}

private final class Box<T>: @unchecked Sendable { var value: T? }

private func copy(_ s: String, _ out: UnsafeMutablePointer<CChar>?, _ cap: Int32) {
    guard let out, cap > 0 else { return }
    let bytes = Array(s.utf8.prefix(Int(cap) - 1))
    for (i, b) in bytes.enumerated() { out[i] = CChar(bitPattern: b) }
    out[bytes.count] = 0
}

/// 1 when this system has SpeechAnalyzer.
@_cdecl("mica_speech_supported")
public func mica_speech_supported() -> Int32 {
    if #available(macOS 26.0, *) { return 1 }
    return 0
}

/// 0 installed, 1 supported but Apple has to download it, 2 not supported, -1 no API.
/// `out` gets the identifier Speech uses for the language asked for.
@_cdecl("mica_speech_status")
public func mica_speech_status(
    _ want: UnsafePointer<CChar>, _ out: UnsafeMutablePointer<CChar>?, _ cap: Int32
) -> Int32 {
    guard #available(macOS 26.0, *) else { return -1 }
    let id = String(cString: want)
    let (code, resolved): (Int32, String) = blocking {
        guard let loc = await SpeechTranscriber.supportedLocale(equivalentTo: Locale(identifier: id))
        else { return (2, "") }
        let have = await SpeechTranscriber.installedLocales
        let ok = have.contains { $0.identifier(.bcp47) == loc.identifier(.bcp47) }
        return (ok ? 0 : 1, loc.identifier(.bcp47))
    }
    copy(resolved, out, cap)
    return code
}

/// The installed languages, one identifier per line.
@_cdecl("mica_speech_installed")
public func mica_speech_installed(_ out: UnsafeMutablePointer<CChar>?, _ cap: Int32) {
    guard #available(macOS 26.0, *) else { return copy("", out, cap) }
    let names: [String] = blocking {
        await SpeechTranscriber.installedLocales.map { $0.identifier(.bcp47) }.sorted()
    }
    copy(names.joined(separator: "\n"), out, cap)
}

/// Ask the system to download a language (only after the person agreed). 0 when done.
@_cdecl("mica_speech_download")
public func mica_speech_download(_ locale: UnsafePointer<CChar>) -> Int32 {
    guard #available(macOS 26.0, *) else { return -1 }
    let id = String(cString: locale)
    return blocking {
        let t = SpeechTranscriber(
            locale: Locale(identifier: id), transcriptionOptions: [], reportingOptions: [],
            attributeOptions: [])
        do {
            if let req = try await AssetInventory.assetInstallationRequest(supporting: [t]) {
                try await req.downloadAndInstall()
            }
            return 0
        } catch { return 1 }
    }
}

@available(macOS 26.0, *)
private final class Job: @unchecked Sendable {
    let transcriber: SpeechTranscriber
    let analyzer: SpeechAnalyzer
    let format: AVAudioFormat
    let cont: AsyncStream<AnalyzerInput>.Continuation
    var collector: Task<Void, Never>?
    var converter: AVAudioConverter?
    var converterRate: Double = 0

    init(
        transcriber: SpeechTranscriber, analyzer: SpeechAnalyzer, format: AVAudioFormat,
        cont: AsyncStream<AnalyzerInput>.Continuation
    ) {
        self.transcriber = transcriber
        self.analyzer = analyzer
        self.format = format
        self.cont = cont
    }
}

/// Start listening in `locale`. Words come back through `cb(ctx, start_ms, end_ms, text,
/// last_of_phrase)`; `start_ms == -1` says everything was delivered after `finish`.
@_cdecl("mica_speech_open")
public func mica_speech_open(
    _ locale: UnsafePointer<CChar>, _ cb: MicaWordCallback, _ ctx: UnsafeMutableRawPointer?
) -> UnsafeMutableRawPointer? {
    guard #available(macOS 26.0, *) else { return nil }
    let id = String(cString: locale)
    let ctxBits = UInt(bitPattern: ctx)
    let job: Job? = blocking {
        let t = SpeechTranscriber(
            locale: Locale(identifier: id), transcriptionOptions: [], reportingOptions: [],
            attributeOptions: [.audioTimeRange])
        let analyzer = SpeechAnalyzer(modules: [t])
        guard let fmt = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [t])
        else { return nil }
        let (stream, cont) = AsyncStream<AnalyzerInput>.makeStream()
        let job = Job(transcriber: t, analyzer: analyzer, format: fmt, cont: cont)
        job.collector = Task {
            do {
                for try await r in t.results {
                    let runs = Array(r.text.runs)
                    // Spaces and other untimed bits ride along in front of the next word.
                    var pending = ""
                    var words: [(Int64, Int64, String)] = []
                    for run in runs {
                        let piece = String(r.text[run.range].characters)
                        guard let range = run.audioTimeRange,
                            !piece.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                        else {
                            pending += piece
                            continue
                        }
                        words.append(
                            (Int64(range.start.seconds * 1000), Int64(range.end.seconds * 1000), pending + piece))
                        pending = ""
                    }
                    for (i, w) in words.enumerated() {
                        w.2.withCString {
                            cb(UnsafeMutableRawPointer(bitPattern: ctxBits), w.0, w.1, $0, i == words.count - 1 ? 1 : 0)
                        }
                    }
                }
            } catch {}
            cb(UnsafeMutableRawPointer(bitPattern: ctxBits), -1, -1, nil, 0)
        }
        do { try await analyzer.start(inputSequence: stream) } catch { return nil }
        return job
    }
    guard let job else { return nil }
    return Unmanaged.passRetained(job).toOpaque()
}

/// Give mono float samples taken at `rate` Hz; `at` is the film time of the first one, or
/// negative when they continue the sound given before.
@_cdecl("mica_speech_feed")
public func mica_speech_feed(
    _ h: UnsafeMutableRawPointer?, _ samples: UnsafePointer<Float>, _ n: Int32, _ rate: Int32,
    _ at: Double
) -> Int32 {
    guard #available(macOS 26.0, *), let h else { return -1 }
    let job = Unmanaged<Job>.fromOpaque(h).takeUnretainedValue()
    guard
        let src = AVAudioFormat(
            commonFormat: .pcmFormatFloat32, sampleRate: Double(rate), channels: 1, interleaved: false),
        let inb = AVAudioPCMBuffer(pcmFormat: src, frameCapacity: AVAudioFrameCount(n))
    else { return -2 }
    inb.frameLength = AVAudioFrameCount(n)
    inb.floatChannelData![0].update(from: samples, count: Int(n))
    if job.converter == nil || job.converterRate != Double(rate) {
        job.converter = AVAudioConverter(from: src, to: job.format)
        job.converterRate = Double(rate)
    }
    guard let conv = job.converter else { return -3 }
    let cap = AVAudioFrameCount(Double(n) * job.format.sampleRate / Double(rate)) + 64
    guard let out = AVAudioPCMBuffer(pcmFormat: job.format, frameCapacity: cap) else { return -4 }
    var given = false
    var err: NSError?
    conv.convert(to: out, error: &err) { _, st in
        if given { st.pointee = .noDataNow; return nil }
        given = true
        st.pointee = .haveData
        return inb
    }
    if err != nil || out.frameLength == 0 { return -5 }
    // A start time only for the first buffer: after that the sound simply goes on (segment
    // times that overlap by a sample make Speech stop with an error).
    job.cont.yield(
        at < 0
            ? AnalyzerInput(buffer: out)
            : AnalyzerInput(buffer: out, bufferStartTime: CMTime(seconds: at, preferredTimescale: 1000)))
    return 0
}

/// No more sound: finish the words still being worked on. The callback gets its -1 at the end.
@_cdecl("mica_speech_finish")
public func mica_speech_finish(_ h: UnsafeMutableRawPointer?) {
    guard #available(macOS 26.0, *), let h else { return }
    let job = Unmanaged<Job>.fromOpaque(h).takeUnretainedValue()
    job.cont.finish()
    Task { try? await job.analyzer.finalizeAndFinishThroughEndOfInput() }
}

/// Stop now and free everything. Call once, after `open` succeeded.
@_cdecl("mica_speech_close")
public func mica_speech_close(_ h: UnsafeMutableRawPointer?) {
    guard #available(macOS 26.0, *), let h else { return }
    let job = Unmanaged<Job>.fromOpaque(h).takeRetainedValue()
    job.cont.finish()
    let a = job.analyzer
    Task { await a.cancelAndFinishNow() }
}
