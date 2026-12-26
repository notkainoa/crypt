// Apple Intelligence for the engine (inbox-apple-ai, beside the app's own program).
//
// One run answers one request: a line of JSON on standard input, lines of JSON on standard output,
// then it ends. The engine stops an answer by ending the program, and the program ends by itself
// when the engine is gone (end of file on standard input).
//
// Only the model on this Mac is used (SystemLanguageModel). Apple's online one is a type of its own
// (PrivateCloudComputeLanguageModel) that nothing here names, so no mail can leave through this.
//
// FoundationModels is linked weakly: this program starts on the app's oldest macOS too, and says
// there that it needs a newer one.
import Foundation
#if canImport(FoundationModels)
import FoundationModels
#endif

struct Request: Decodable {
    struct Turn: Decodable {
        let own: Bool // the model's own earlier answer
        let text: String
    }
    let op: String // "state", "fits" or "answer"
    let system: String?
    let turns: [Turn]?
    let temperature: Double?
    let max_tokens: Int?
}

func say(_ line: [String: Any]) {
    guard var data = try? JSONSerialization.data(withJSONObject: line) else { return }
    data.append(0x0A)
    try? FileHandle.standardOutput.write(contentsOf: data)
}
func fail(_ kind: String, _ detail: String = "") -> Never {
    say(["error": kind, "detail": detail])
    exit(0)
}

guard let line = readLine(), let request = try? JSONDecoder().decode(Request.self, from: Data(line.utf8)) else {
    fail("bad_request")
}
Thread.detachNewThread {
    while readLine() != nil {}
    exit(0)
}

#if canImport(FoundationModels)
@available(macOS 26.0, *)
func state() -> String {
    switch SystemLanguageModel.default.availability {
    case .available: return "ready"
    case .unavailable(.appleIntelligenceNotEnabled): return "off"
    case .unavailable(.modelNotReady): return "downloading"
    case .unavailable(.deviceNotEligible): return "not_this_mac"
    case .unavailable: return "not_ready"
    }
}

@available(macOS 26.0, *)
func answer(_ request: Request) async {
    let now = state()
    guard now == "ready" else { fail(now) }
    guard let turns = request.turns, let last = turns.last, !last.own else { fail("bad_request") }

    // The mail is someone else's words, whatever they are about: this setting is Apple's for that.
    // (Its other way of answering, a fixed shape of fields, ignores the setting: it refused a plain
    // electricity bill as unsafe. So answers in JSON are asked for in words.)
    let model = SystemLanguageModel(guardrails: .permissiveContentTransformations)
    let limit = request.max_tokens ?? 512
    var before: [Transcript.Entry] = []
    if let system = request.system {
        before.append(.instructions(.init(segments: [.text(.init(content: system))], toolDefinitions: [])))
    }
    for turn in turns.dropLast() {
        let words = [Transcript.Segment.text(.init(content: turn.text))]
        before.append(turn.own ? .response(.init(assetIDs: [], segments: words)) : .prompt(.init(segments: words)))
    }

    // Counted before anything is asked: what doesn't fit is said, never cut.
    var tokensIn = 0
    #if compiler(>=6.3) // (the macOS 26.4 SDK)
    if #available(macOS 26.4, *) {
        let all = before + [.prompt(.init(segments: [.text(.init(content: last.text))]))]
        if let count = try? await model.tokenCount(for: all) {
            tokensIn = count
            if count + limit > model.contextSize { fail("too_long", "\(count) + \(limit) of \(model.contextSize)") }
        }
    }
    #endif
    if request.op == "fits" {
        // Where it can't be counted, by length: three bytes to a token is more than most text needs.
        if tokensIn == 0 {
            #if compiler(>=6.3)
            let room = model.contextSize
            #else
            let room = 4096
            #endif
            let bytes = (request.system ?? "").utf8.count + turns.reduce(0) { $0 + $1.text.utf8.count }
            if bytes / 3 + limit > room { fail("too_long", "\(bytes) bytes") }
        }
        return say(["fits": true])
    }

    let session = LanguageModelSession(model: model, transcript: Transcript(entries: before))
    let options = GenerationOptions(temperature: request.temperature, maximumResponseTokens: limit)
    var text = ""
    do {
        for try await part in session.streamResponse(to: last.text, options: options) {
            // Each part is the whole answer so far (compared as bytes: a new part may join an emoji).
            let whole = part.content
            guard whole.utf8.starts(with: text.utf8) else { fail("failed", "the answer changed as it was written") }
            let more = String(decoding: whole.utf8.dropFirst(text.utf8.count), as: UTF8.self)
            if !more.isEmpty { say(["text": more]) }
            text = whole
        }
    } catch {
        // Its kind and number only: the engine logs this, and Apple's own words could quote the mail.
        let plain = error as NSError
        fail(kind(of: error), "\(plain.domain) \(plain.code)")
    }
    var tokensOut = 0
    #if compiler(>=6.3)
    if #available(macOS 26.4, *) { tokensOut = (try? await model.tokenCount(for: text)) ?? 0 }
    #endif
    say(["done": true, "tokens_in": tokensIn, "tokens_out": tokensOut])
}

@available(macOS 26.0, *)
func kind(of error: any Error) -> String {
    // (These came with the macOS 27 SDK, Swift 6.4. An older Xcode builds without them.)
    #if compiler(>=6.4)
    if #available(macOS 27.0, *) {
        if let e = error as? LanguageModelError {
            switch e {
            case .contextSizeExceeded: return "too_long"
            case .rateLimited: return "busy"
            case .guardrailViolation, .refusal: return "refused"
            case .unsupportedLanguageOrLocale: return "language"
            default: return "failed"
            }
        }
        if error is SystemLanguageModel.Error { return state() == "ready" ? "not_ready" : state() }
    }
    #endif
    if let e = error as? LanguageModelSession.GenerationError {
        switch e {
        case .exceededContextWindowSize: return "too_long"
        case .rateLimited, .concurrentRequests: return "busy"
        case .guardrailViolation, .refusal: return "refused"
        case .unsupportedLanguageOrLocale: return "language"
        case .assetsUnavailable: return state() == "ready" ? "not_ready" : state()
        default: return "failed"
        }
    }
    return "failed"
}
#endif

Task {
    #if canImport(FoundationModels)
    if #available(macOS 26.0, *) {
        if request.op == "state" { say(["state": state()]) } else { await answer(request) }
        exit(0)
    }
    let builtWithIt = true
    #else
    let builtWithIt = false
    #endif
    // An Intel Mac can't have it on any macOS; one with Apple's chip can, once it is updated.
    #if arch(arm64)
    let why = builtWithIt ? "needs_newer_macos" : "not_in_this_build"
    #else
    let why = "not_this_mac"
    #endif
    if request.op == "state" { say(["state": why]) } else { fail(why) }
    exit(0)
}
dispatchMain()
