// A small C interface over Apple's on-device Translation framework, for caption translation.
// Built into a static library by build.rs. `TranslationSession(installedSource:target:)` (macOS
// 26) makes a session without SwiftUI; it only works for language pairs that are already
// installed, so nothing here ever starts a download. Translation is linked weakly and every
// call checks `#available`, so older systems load the app and only find "not supported".
// Text never leaves the Mac.

import Foundation
import Translation

public typealias MicaTranslatedCallback = @convention(c) (
    UnsafeMutableRawPointer?, Int32, UnsafePointer<CChar>?
) -> Void

private final class Box<T>: @unchecked Sendable { var value: T? }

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

/// 1 when this system has a session that can be made without SwiftUI.
@_cdecl("mica_translate_supported")
public func mica_translate_supported() -> Int32 {
    if #available(macOS 26.0, *) { return 1 }
    return 0
}

/// 0 installed (both languages, works offline), 1 supported but Apple has to download it,
/// 2 not supported, -1 no API.
@_cdecl("mica_translate_status")
public func mica_translate_status(_ from: UnsafePointer<CChar>, _ to: UnsafePointer<CChar>) -> Int32 {
    guard #available(macOS 26.0, *) else { return -1 }
    let (a, b) = (String(cString: from), String(cString: to))
    return blocking {
        let s = await LanguageAvailability().status(
            from: Locale.Language(identifier: a), to: Locale.Language(identifier: b))
        switch s {
        case .installed: return 0
        case .supported: return 1
        default: return 2
        }
    }
}

@available(macOS 26.0, *)
private final class Handle: @unchecked Sendable {
    let session: TranslationSession
    init(_ s: TranslationSession) { session = s }
}

/// A session for an installed pair; nil otherwise (it checks again, so it never downloads).
@_cdecl("mica_translate_open")
public func mica_translate_open(
    _ from: UnsafePointer<CChar>, _ to: UnsafePointer<CChar>
) -> UnsafeMutableRawPointer? {
    guard #available(macOS 26.0, *) else { return nil }
    guard mica_translate_status(from, to) == 0 else { return nil }
    let s = TranslationSession(
        installedSource: Locale.Language(identifier: String(cString: from)),
        target: Locale.Language(identifier: String(cString: to)))
    return Unmanaged.passRetained(Handle(s)).toOpaque()
}

/// Translate `n` texts (blocking). `cb(ctx, index, text)` runs once per text that came
/// back. 0 when all were delivered.
@_cdecl("mica_translate_batch")
public func mica_translate_batch(
    _ h: UnsafeMutableRawPointer, _ n: Int32, _ texts: UnsafePointer<UnsafePointer<CChar>?>,
    _ cb: MicaTranslatedCallback, _ ctx: UnsafeMutableRawPointer?
) -> Int32 {
    guard #available(macOS 26.0, *) else { return -1 }
    let handle = Unmanaged<Handle>.fromOpaque(h).takeUnretainedValue()
    var requests: [TranslationSession.Request] = []
    for i in 0..<Int(n) {
        let t = texts[i].map { String(cString: $0) } ?? ""
        requests.append(TranslationSession.Request(sourceText: t, clientIdentifier: String(i)))
    }
    let ctxBits = UInt(bitPattern: ctx)
    let sent = requests
    let out: [(Int32, String)]? = blocking {
        do {
            let rs = try await handle.session.translations(from: sent)
            return rs.compactMap { r in
                r.clientIdentifier.flatMap { Int32($0) }.map { ($0, r.targetText) }
            }
        } catch { return nil }
    }
    guard let out else { return 1 }
    let c = UnsafeMutableRawPointer(bitPattern: ctxBits)
    for (i, t) in out { t.withCString { cb(c, i, $0) } }
    return out.count == Int(n) ? 0 : 1
}

@_cdecl("mica_translate_close")
public func mica_translate_close(_ h: UnsafeMutableRawPointer) {
    guard #available(macOS 26.0, *) else { return }
    Unmanaged<Handle>.fromOpaque(h).release()
}
