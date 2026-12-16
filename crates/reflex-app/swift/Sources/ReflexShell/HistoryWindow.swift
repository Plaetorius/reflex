// The History window: the last requests from the engine's request log,
// newest first. Read only: nothing here writes the log. Reading and
// wording are HistoryLog and HistoryText (ReflexShellCore); this file
// draws the rows. The file is read off the main thread, on open and when
// a request finishes while the window is shown.

import AppKit
import ReflexProtocol
import ReflexShellCore
import SwiftUI

final class HistoryModel: ObservableObject {
    @Published var rows: [HistoryRow] = []
    @Published var loaded = false
    @Published var now = Date()
    @Published var file: URL?
    /// A reply opened from the pill's "More in History": shown whole at
    /// the top, selectable.
    @Published var reply: Reply?
}

final class HistoryWindow: NSObject, NSWindowDelegate {
    private let model = HistoryModel()
    private let window: NSWindow
    private let queue = DispatchQueue(label: "reflex-history-read", qos: .userInitiated)
    private var generation = 0

    /// The log file (the engine's hello names it; else the default place).
    var file: URL? {
        didSet { if window.isVisible, file != oldValue { reload() } }
    }

    override init() {
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 760, height: 560),
            styleMask: [.titled, .closable, .resizable, .fullSizeContentView], backing: .buffered, defer: true)
        super.init()
        window.title = "Reflex History"
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.isMovableByWindowBackground = true
        window.isReleasedWhenClosed = false
        window.minSize = NSSize(width: 560, height: 360)
        window.standardWindowButton(.miniaturizeButton)?.isHidden = true
        if #available(macOS 26, *) {
            window.isOpaque = false
            window.backgroundColor = .clear
        }
        window.delegate = self
        let host = NSHostingView(rootView: HistoryView(model: model, refresh: { [weak self] in self?.reload() }))
        host.frame = NSRect(x: 0, y: 0, width: 760, height: 560)
        window.contentView = host
    }

    func show() {
        NSApp.activate()
        if !window.isVisible { window.center() }
        window.makeKeyAndOrderFront(nil)
        reload()
    }

    /// "More in History" on a cut reply: the whole answer at the top.
    func showReply(_ r: Reply) {
        model.reply = r
        show()
    }

    /// A request finished: re-read when shown.
    func requestFinished() {
        guard window.isVisible else { return }
        // The engine writes its record as the request ends; give it a beat.
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { [weak self] in self?.reload() }
    }

    func reload() {
        generation += 1
        let mine = generation
        let url = file
        model.file = url
        queue.async { [weak self] in
            let rows = url.map { HistoryLog.read($0) } ?? []
            DispatchQueue.main.async {
                guard let self, self.generation == mine else { return }
                self.model.rows = rows
                self.model.now = Date()
                self.model.loaded = true
            }
        }
    }
}

// MARK: View

struct HistoryView: View {
    @ObservedObject var model: HistoryModel
    var refresh: () -> Void
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        ZStack {
            WindowGlass().ignoresSafeArea()
            (scheme == .dark ? Color.black.opacity(0.18) : Color.white.opacity(0.25)).ignoresSafeArea()
            RadialGradient(colors: [Brand.glow.opacity(scheme == .dark ? 0.22 : 0.12), .clear],
                           center: UnitPoint(x: 0.5, y: 0.0), startRadius: 0, endRadius: 360)
                .ignoresSafeArea()
            VStack(alignment: .leading, spacing: 12) {
                header
                if let r = model.reply { ReplyEntry(reply: r, close: { model.reply = nil }) }
                if model.rows.isEmpty {
                    empty
                } else {
                    list
                }
            }
            .padding(.horizontal, 24)
            .padding(.top, 34)
            .padding(.bottom, 18)
        }
        .frame(minWidth: 560, minHeight: 360)
    }

    private var header: some View {
        HStack(alignment: .firstTextBaseline) {
            Text("History").font(.system(size: 26, weight: .bold, design: .rounded))
            Text(model.rows.isEmpty ? "" : "Last \(model.rows.count) requests")
                .font(.system(size: 12)).foregroundStyle(.secondary)
            Spacer()
            Button("Refresh", action: refresh).buttonStyle(SmallCapsule(prominent: false))
        }
    }

    private var empty: some View {
        VStack(spacing: 6) {
            Spacer()
            Image(systemName: "clock.arrow.circlepath").font(.system(size: 28, weight: .semibold))
                .foregroundStyle(Brand.accentFlat)
            Text(model.loaded ? "No requests yet" : "Reading the log…").font(.system(size: 14, weight: .semibold))
            Text(model.file == nil ? "The request log could not be found."
                                   : "Requests show here once Reflex has handled one.")
                .font(.system(size: 12)).foregroundStyle(.secondary)
            Spacer()
        }
        .frame(maxWidth: .infinity)
    }

    private var list: some View {
        ScrollView {
            LazyVStack(spacing: 6) {
                ForEach(model.rows) { HistoryRowView(row: $0, now: model.now) }
            }
            .padding(.bottom, 4)
        }
    }
}

/// The whole of a reply, from the pill's "More in History".
struct ReplyEntry: View {
    let reply: Reply
    let close: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Label("Reflex's answer", systemImage: "text.bubble.fill")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(Brand.accentFlat)
                Spacer()
                Button(action: close) { Image(systemName: "xmark").font(.system(size: 10, weight: .bold)) }
                    .buttonStyle(.plain).foregroundStyle(.secondary).help("Hide the answer")
            }
            ScrollView {
                Text(reply.text)
                    .font(.system(size: 13))
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(maxHeight: 180)
        }
        .padding(12)
        .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(.primary.opacity(0.05)))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(.primary.opacity(0.08), lineWidth: 0.75))
    }
}

struct HistoryRowView: View {
    let row: HistoryRow
    let now: Date

    var body: some View {
        let outcome = HistoryText.outcome(row)
        HStack(alignment: .center, spacing: 12) {
            Text(HistoryText.time(row.at, now: now))
                .font(.system(size: 11.5).monospacedDigit())
                .foregroundStyle(.secondary)
                .frame(width: 104, alignment: .leading)
            VStack(alignment: .leading, spacing: 2) {
                Text(HistoryText.heard(row))
                    .italic(row.heard == nil)
                    .font(.system(size: 13, weight: row.heard == nil ? .regular : .medium))
                    .foregroundStyle(row.heard == nil ? AnyShapeStyle(.tertiary) : AnyShapeStyle(.primary))
                    .lineLimit(1).truncationMode(.tail)
                Text(HistoryText.routine(row))
                    .font(.system(size: 11.5, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1).truncationMode(.middle)
            }
            Spacer(minLength: 8)
            if let ms = row.timeToDoneMs {
                Text(HistoryText.duration(ms))
                    .font(.system(size: 11.5).monospacedDigit())
                    .foregroundStyle(.secondary)
            }
            OutcomeTag(text: outcome.text, tone: outcome.tone)
        }
        .padding(.horizontal, 12)
        .frame(minHeight: 48)
        .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(.primary.opacity(0.05)))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(.primary.opacity(0.08), lineWidth: 0.75))
        .help(row.source.map { "Source: \($0)" } ?? "")
    }
}

/// The outcome as a small capsule, like the onboarding's Granted pill.
struct OutcomeTag: View {
    let text: String
    let tone: HistoryTone

    private var color: Color {
        switch tone {
        case .success: return .green
        case .neutral: return .secondary
        case .failure: return .red
        }
    }

    var body: some View {
        Text(text)
            .font(.system(size: 11, weight: .semibold))
            .foregroundStyle(color)
            .lineLimit(1)
            .padding(.horizontal, 9)
            .frame(height: 22)
            .background(Capsule().fill(color.opacity(0.14)))
            .fixedSize()
    }
}
