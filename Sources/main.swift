// Zooompile — select a screen area, OCR it, copy the text, keep a cyclable clipboard history.
import AppKit
import SwiftUI
import Vision
import Carbon

// MARK: - Model / history store

struct Clip: Codable, Identifiable, Equatable {
    var id = UUID()
    var text: String
    var date = Date()
    var source: String // "OCR" or "Copy"
}

final class Store: ObservableObject {
    static let shared = Store()

    @Published var clips: [Clip] = []   // newest first
    @Published var index = 0            // currently selected clip (0 = newest)
    @Published var status = "Ready"

    private var lastChange = NSPasteboard.general.changeCount
    private let maxItems = 200
    private let file: URL = {
        let dir = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Zooompile")
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir.appendingPathComponent("history.json")
    }()

    init() {
        if let d = try? Data(contentsOf: file), let c = try? JSONDecoder().decode([Clip].self, from: d) { clips = c }
        // Also record normal ⌘C copies made in any app.
        Timer.scheduledTimer(withTimeInterval: 0.4, repeats: true) { [weak self] _ in self?.poll() }
    }

    private func save() {
        if let d = try? JSONEncoder().encode(clips) { try? d.write(to: file, options: .atomic) }
    }

    private func poll() {
        let pb = NSPasteboard.general
        guard pb.changeCount != lastChange else { return }
        lastChange = pb.changeCount
        if let s = pb.string(forType: .string) { add(s, source: "Copy", copy: false) }
    }

    func add(_ raw: String, source: String, copy: Bool) {
        let text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        clips.removeAll { $0.text == text }
        clips.insert(Clip(text: text, source: source), at: 0)
        if clips.count > maxItems { clips.removeLast(clips.count - maxItems) }
        index = 0
        if copy { write(text) }
        save()
    }

    /// Put text on the system clipboard without re-adding it to history.
    private func write(_ text: String) {
        let pb = NSPasteboard.general
        pb.clearContents()
        pb.setString(text, forType: .string)
        lastChange = pb.changeCount
    }

    func select(_ i: Int, hud: Bool = true) {
        guard clips.indices.contains(i) else { return }
        index = i
        write(clips[i].text)
        status = "Clipboard ← item \(i + 1)"
        if hud { HUD.show("\(i + 1) / \(clips.count)", clips[i].text) }
    }

    /// Paste clip i into the frontmost app, then restore whatever was on the clipboard before.
    func paste(_ i: Int) {
        guard clips.indices.contains(i) else { return }
        let trusted = Paster.isTrusted(prompt: true)
        Log.write("paste item \(i + 1), accessibility=\(trusted)")
        guard trusted else {
            select(i, hud: false)
            HUD.show("Copied (not pasted)", "Allow Zooompile in System Settings → Privacy & Security → Accessibility to paste directly.")
            return
        }
        let pb = NSPasteboard.general
        let saved: [NSPasteboardItem] = (pb.pasteboardItems ?? []).map { item in
            let copy = NSPasteboardItem()
            for t in item.types { if let d = item.data(forType: t) { copy.setData(d, forType: t) } }
            return copy
        }
        index = i
        write(clips[i].text)
        status = "Pasted item \(i + 1)"
        Paster.sendCommandV {
            Log.write("sent ⌘V to \(NSWorkspace.shared.frontmostApplication?.bundleIdentifier ?? "?")")
            // Give the target app time to read the clipboard before restoring it.
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) {
                pb.clearContents()
                if !saved.isEmpty { pb.writeObjects(saved) }
                self.lastChange = pb.changeCount
            }
        }
    }

    /// +1 = older, -1 = newer (wraps around).
    func cycle(_ delta: Int) {
        guard !clips.isEmpty else { HUD.show("History is empty"); return }
        select((index + delta + clips.count) % clips.count)
    }

    func delete(_ clip: Clip) {
        clips.removeAll { $0.id == clip.id }
        index = min(index, max(clips.count - 1, 0))
        save()
    }

    func clear() { clips = []; index = 0; save() }

    var captureCount: Int { clips.filter { $0.source == "OCR" }.count }

    /// Empties the capture wheel; normal ⌘C copies stay in history.
    func clearCaptures() {
        clips.removeAll { $0.source == "OCR" }
        index = 0
        status = "Capture wheel cleared"
        save()
    }
}

// MARK: - Area capture + OCR

enum OCR {
    static func text(in cg: CGImage) -> String {
        let req = VNRecognizeTextRequest()
        req.recognitionLevel = .accurate
        req.usesLanguageCorrection = true
        try? VNImageRequestHandler(cgImage: cg).perform([req])
        return (req.results ?? []).compactMap { $0.topCandidates(1).first?.string }.joined(separator: "\n")
    }

    static func text(inFile path: String) -> String? {
        guard let img = NSImage(contentsOfFile: path),
              let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return nil }
        return text(in: cg)
    }
}

enum Capture {
    static func run() {
        let store = Store.shared
        store.status = "Drag to select an area (Esc to cancel)…"
        let path = NSTemporaryDirectory() + "zooompile-\(UUID().uuidString).png"
        DispatchQueue.global(qos: .userInitiated).async {
            let p = Process()
            p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
            p.arguments = ["-i", "-x", path] // interactive area selection, no sound
            try? p.run()
            p.waitUntilExit()
            defer { try? FileManager.default.removeItem(atPath: path) }
            guard let text = OCR.text(inFile: path) else {
                DispatchQueue.main.async { store.status = "Capture cancelled" }
                return
            }
            DispatchQueue.main.async {
                if text.isEmpty {
                    store.status = "No text found in selection"
                    HUD.show("No text found")
                } else {
                    store.add(text, source: "OCR", copy: true)
                    store.status = "Copied \(text.count) characters"
                    HUD.show("Copied", text)
                }
            }
        }
    }
}

// MARK: - Small diagnostic log (never contains clip text)

enum Log {
    static let url = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        .appendingPathComponent("Zooompile/debug.log")

    static func write(_ s: String) {
        let line = Data("\(Date().ISO8601Format()) \(s)\n".utf8)
        if let h = try? FileHandle(forWritingTo: url) {
            defer { try? h.close() }
            _ = try? h.seekToEnd()
            try? h.write(contentsOf: line)
        } else {
            try? line.write(to: url)
        }
    }
}

// MARK: - Synthesized ⌘V (needs Accessibility permission)

enum Paster {
    static func isTrusted(prompt: Bool) -> Bool {
        let opts = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: prompt] as CFDictionary
        return AXIsProcessTrustedWithOptions(opts)
    }

    static func sendCommandV(then done: @escaping () -> Void) {
        // Wait until the user lets go of ⌃⌥ so they don't mix into our ⌘V (max 1s).
        waitForModifiersUp(until: Date().addingTimeInterval(1)) {
            let src = CGEventSource(stateID: .combinedSessionState)
            let v = CGKeyCode(kVK_ANSI_V)
            let down = CGEvent(keyboardEventSource: src, virtualKey: v, keyDown: true)
            let up = CGEvent(keyboardEventSource: src, virtualKey: v, keyDown: false)
            down?.flags = .maskCommand
            up?.flags = .maskCommand
            down?.post(tap: .cghidEventTap)
            up?.post(tap: .cghidEventTap)
            done()
        }
    }

    private static func waitForModifiersUp(until deadline: Date, _ go: @escaping () -> Void) {
        let held = CGEventSource.flagsState(.combinedSessionState)
            .intersection([.maskControl, .maskAlternate, .maskCommand, .maskShift])
        if held.isEmpty || Date() > deadline { go(); return }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.02) { waitForModifiersUp(until: deadline, go) }
    }
}

// MARK: - Global hotkeys (Carbon; no Accessibility permission needed)

enum HotKeys {
    static var actions: [UInt32: (press: () -> Void, release: (() -> Void)?)] = [:]
    static var refs: [EventHotKeyRef?] = []

    static func install() {
        var specs = [
            EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed)),
            EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyReleased)),
        ]
        InstallEventHandler(GetApplicationEventTarget(), { _, event, _ in
            var hk = EventHotKeyID()
            GetEventParameter(event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID),
                              nil, MemoryLayout<EventHotKeyID>.size, nil, &hk)
            let pressed = GetEventKind(event) == UInt32(kEventHotKeyPressed)
            DispatchQueue.main.async {
                ModifierTap.cancel()
                guard let a = HotKeys.actions[hk.id] else { return }
                if pressed { a.press() } else { a.release?() }
            }
            return noErr
        }, 2, &specs, nil, nil)
    }

    static func register(_ keyCode: Int, onRelease: (() -> Void)? = nil, _ action: @escaping () -> Void) {
        let id = UInt32(actions.count + 1)
        var ref: EventHotKeyRef?
        RegisterEventHotKey(UInt32(keyCode), UInt32(controlKey | optionKey),
                            EventHotKeyID(signature: OSType(0x5A4F4F4D), id: id),
                            GetApplicationEventTarget(), 0, &ref)
        refs.append(ref)
        actions[id] = (action, onRelease)
    }
}

// MARK: - Tap ⌃⌥ on its own (Carbon can't register modifier-only shortcuts)

/// Fires when ⌃ and ⌥ are pressed together and released without any other key or click in between.
enum ModifierTap {
    static var action: () -> Void = {}
    private static var armedAt: Date?
    private static var counts: [UInt32] = []
    private static var dirty = false

    /// Called when another shortcut uses ⌃⌥, so letting go doesn't also toggle the window.
    static func cancel() { dirty = true }

    static func start() {
        let t = Timer(timeInterval: 1.0 / 40, repeats: true) { _ in poll() }
        RunLoop.main.add(t, forMode: .common)
    }

    private static func inputCounts() -> [UInt32] {
        [CGEventType.keyDown, .leftMouseDown, .rightMouseDown]
            .map { CGEventSource.counterForEventType(.combinedSessionState, eventType: $0) }
    }

    private static func poll() {
        let held = CGEventSource.flagsState(.combinedSessionState)
            .intersection([.maskControl, .maskAlternate, .maskCommand, .maskShift])
        let both: CGEventFlags = [.maskControl, .maskAlternate]
        if held.isEmpty {
            if let start = armedAt, !dirty, inputCounts() == counts, Date().timeIntervalSince(start) < 0.8 { action() }
            armedAt = nil
            dirty = false
        } else if held.contains(.maskCommand) || held.contains(.maskShift) {
            dirty = true
        } else if held == both, armedAt == nil {
            armedAt = Date()
            counts = inputCounts()
        }
    }
}

// MARK: - HUD toast near the cursor

struct HUDView: View {
    let title: String
    let body_: String
    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(.headline)
            if !body_.isEmpty { Text(body_).font(.callout).lineLimit(4) }
        }
        .foregroundStyle(.white)
        .padding(12)
        .frame(maxWidth: 360, alignment: .leading)
        .background(Color.black.opacity(0.82), in: RoundedRectangle(cornerRadius: 10))
    }
}

enum HUD {
    static var panel: NSPanel?
    static var hideWork: DispatchWorkItem?

    static func show(_ title: String, _ body: String = "") {
        let p = panel ?? {
            let p = NSPanel(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
            p.level = .statusBar
            p.isOpaque = false
            p.backgroundColor = .clear
            p.ignoresMouseEvents = true
            p.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
            panel = p
            return p
        }()
        let host = NSHostingView(rootView: HUDView(title: title, body_: body))
        p.contentView = host
        let size = host.fittingSize
        let m = NSEvent.mouseLocation
        let screen = NSScreen.screens.first { $0.frame.contains(m) }?.visibleFrame ?? .zero
        var origin = NSPoint(x: m.x + 18, y: m.y - size.height - 18)
        origin.x = min(origin.x, screen.maxX - size.width - 8)
        origin.y = max(origin.y, screen.minY + 8)
        p.setFrame(NSRect(origin: origin, size: size), display: true)
        p.alphaValue = 1
        p.orderFrontRegardless()

        hideWork?.cancel()
        let w = DispatchWorkItem {
            NSAnimationContext.runAnimationGroup({ $0.duration = 0.25; p.animator().alphaValue = 0 }) {
                if p.alphaValue == 0 { p.orderOut(nil) }
            }
        }
        hideWork = w
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.6, execute: w)
    }
}

// MARK: - Temporary history window

struct HistoryView: View {
    @ObservedObject var store = Store.shared

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Button { Capture.run() } label: { Label("Capture Area", systemImage: "text.viewfinder") }
                Spacer()
                Button { store.cycle(1) } label: { Image(systemName: "chevron.left") }.help("Older (⌃⌥[)")
                Text(store.clips.isEmpty ? "0 / 0" : "\(store.index + 1) / \(store.clips.count)")
                    .monospacedDigit().frame(minWidth: 60)
                Button { store.cycle(-1) } label: { Image(systemName: "chevron.right") }.help("Newer (⌃⌥])")
                Button("Clear Wheel (\(store.captureCount))") { store.clearCaptures() }
                    .disabled(store.captureCount == 0)
                    .help("Remove all screen captures from the pie")
                Button("Clear All") { store.clear() }.disabled(store.clips.isEmpty)
            }
            .padding(10)
            Divider()

            TimelineView(.periodic(from: .now, by: 2)) { _ in
                if !Paster.isTrusted(prompt: false) {
                    HStack {
                        Label("Pasting is off: allow Zooompile under Accessibility.", systemImage: "exclamationmark.triangle.fill")
                        Spacer()
                        Button("Open Settings") {
                            NSWorkspace.shared.open(URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")!)
                        }
                    }
                    .padding(10)
                    .background(Color.orange.opacity(0.25))
                }
            }

            if store.clips.isEmpty {
                VStack(spacing: 8) {
                    Image(systemName: "doc.on.clipboard").font(.largeTitle).foregroundStyle(.secondary)
                    Text("No clips yet").font(.headline)
                    Text("Press ⌃⌥S and drag over any text on screen,\nor just copy something with ⌘C.")
                        .multilineTextAlignment(.center).foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollViewReader { proxy in
                    List {
                        ForEach(Array(store.clips.enumerated()), id: \.element.id) { i, clip in
                            row(i, clip)
                                .id(clip.id)
                                .contentShape(Rectangle())
                                .onTapGesture { store.select(i, hud: false) }
                                .contextMenu { Button("Delete") { store.delete(clip) } }
                        }
                    }
                    .onChange(of: store.index) { _, new in
                        guard store.clips.indices.contains(new) else { return }
                        withAnimation { proxy.scrollTo(store.clips[new].id, anchor: .center) }
                    }
                }
            }

            Divider()
            HStack {
                Text(store.status).lineLimit(1)
                Spacer()
                Text("⌃⌥S capture · ⌃⌥V pie · ⌃⌥[ ] cycle · tap ⌃⌥ window")
            }
            .font(.caption).foregroundStyle(.secondary)
            .padding(8)
        }
        .frame(minWidth: 580, minHeight: 420)
    }

    func row(_ i: Int, _ clip: Clip) -> some View {
        let current = i == store.index
        return HStack(alignment: .top, spacing: 10) {
            Text("\(i + 1)").monospacedDigit().foregroundStyle(.secondary).frame(width: 26, alignment: .trailing)
            VStack(alignment: .leading, spacing: 4) {
                Text(clip.text).lineLimit(3).textSelection(.enabled)
                HStack(spacing: 6) {
                    Text(clip.source)
                        .font(.caption2.bold())
                        .padding(.horizontal, 5).padding(.vertical, 1)
                        .background((clip.source == "OCR" ? Color.purple : Color.gray).opacity(0.25), in: Capsule())
                    Text(clip.date, style: .relative).font(.caption2).foregroundStyle(.secondary)
                }
            }
            Spacer()
            if current { Image(systemName: "checkmark.circle.fill").foregroundStyle(Color.accentColor) }
        }
        .padding(6)
        .background(current ? Color.accentColor.opacity(0.18) : .clear, in: RoundedRectangle(cornerRadius: 6))
    }
}

// MARK: - App

final class AppDelegate: NSObject, NSApplicationDelegate {
    var statusItem: NSStatusItem!
    var window: NSWindow?

    func applicationDidFinishLaunching(_ n: Notification) {
        _ = Store.shared
        Log.write("launch, accessibility=\(Paster.isTrusted(prompt: true))")

        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        statusItem.button?.image = NSImage(systemSymbolName: "text.viewfinder", accessibilityDescription: "Zooompile")
        let menu = NSMenu()
        menu.addItem(item("Capture Area   ⌃⌥S", #selector(capture)))
        menu.addItem(item("Show History   ⌃⌥", #selector(showWindow)))
        menu.addItem(.separator())
        menu.addItem(item("Quit Zooompile", #selector(quit)))
        statusItem.menu = menu

        HotKeys.install()
        HotKeys.register(kVK_ANSI_S) { Capture.run() }
        HotKeys.register(kVK_ANSI_LeftBracket) { Store.shared.cycle(1) }
        HotKeys.register(kVK_ANSI_RightBracket) { Store.shared.cycle(-1) }
        HotKeys.register(kVK_ANSI_V, onRelease: { Ring.release() }) { Ring.press() }
        HotKeys.register(kVK_ANSI_H) { [weak self] in self?.toggleWindow() }
        ModifierTap.action = { [weak self] in self?.toggleWindow() }
        ModifierTap.start()

        if ProcessInfo.processInfo.environment["ZOOOMPILE_DEMO_RING"] != nil {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { Ring.open() }
        } else {
            showWindow()
        }
    }

    private func item(_ title: String, _ sel: Selector) -> NSMenuItem {
        let i = NSMenuItem(title: title, action: sel, keyEquivalent: "")
        i.target = self
        return i
    }

    @objc func capture() { Capture.run() }
    @objc func quit() { NSApp.terminate(nil) }

    var previousApp: NSRunningApplication?

    /// Show the window, or hide it and hand focus back to the app you were in.
    func toggleWindow() {
        if let w = window, w.isVisible, NSApp.isActive {
            w.orderOut(nil)
            previousApp?.activate()
        } else {
            showWindow()
        }
    }

    @objc func showWindow() {
        if let front = NSWorkspace.shared.frontmostApplication, front != .current { previousApp = front }
        if window == nil {
            let w = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 600, height: 600),
                             styleMask: [.titled, .closable, .resizable, .miniaturizable],
                             backing: .buffered, defer: false)
            w.title = "Zooompile — Clipboard History"
            w.contentView = NSHostingView(rootView: HistoryView())
            w.isReleasedWhenClosed = false
            w.center()
            w.collectionBehavior = [.moveToActiveSpace]
            window = w
        }
        NSApp.activate(ignoringOtherApps: true)
        window?.makeKeyAndOrderFront(nil)
    }
}

// Test hook: `Zooompile --ocr image.png` prints recognized text and exits.
if let i = CommandLine.arguments.firstIndex(of: "--ocr"), i + 1 < CommandLine.arguments.count {
    print(OCR.text(inFile: CommandLine.arguments[i + 1]) ?? "<could not load image>")
    exit(0)
}

let app = NSApplication.shared
let delegate = AppDelegate()
app.delegate = delegate
app.setActivationPolicy(.accessory)
app.run()
