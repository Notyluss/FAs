// Donut "liquid glass" capture picker: hold ⌃⌥V, aim at a slice, release to paste.
// A quick tap leaves it open: click a slice to paste, Esc / click outside / ⌃⌥V closes.
import AppKit
import SwiftUI
import Carbon

final class RingModel: ObservableObject {
    @Published var clips: [Clip] = []
    @Published var hovered: Int?
    @Published var shown = false
}

enum Ring {
    static let size: CGFloat = 400      // panel size
    static let outer: CGFloat = 165     // donut outer radius
    static let inner: CGFloat = 72      // donut inner radius (the hole)
    static let gap: CGFloat = 3         // half the gap between slices, in points
    static let pop: CGFloat = 10        // how far the hovered slice slides out
    static let maxItems = 8

    static let model = RingModel()
    static var panel: NSPanel?
    static var timer: Timer?
    static var center = NSPoint.zero
    static var active = false
    static var holding = false   // ⌃⌥V still held since opening
    static var monitors: [Any] = []
    static var escRef: EventHotKeyRef?
    static let escID: UInt32 = 99

    /// Angle (radians, y-down, 0 = right, clockwise) at the middle of slice i. Slice 0 is at the top.
    static func midAngle(_ i: Int, of n: Int) -> CGFloat {
        -CGFloat.pi / 2 + 2 * .pi * CGFloat(i) / CGFloat(max(n, 1))
    }

    static func press() {
        guard !holding else { return } // ignore key auto-repeat
        if active { dismiss(); return }
        open()
        holding = active
    }

    /// Keys let go: paste the hovered slice, otherwise leave the pie open.
    static func release() {
        guard holding else { Log.write("release ignored (not holding)"); return }
        updateHover()
        Log.write("release: slice \(model.hovered.map { String($0 + 1) } ?? "none")")
        if model.hovered != nil { click() }
        holding = false
    }

    static func open() {
        // One slice per screen capture (OCR), newest first, up to 8.
        let clips = Array(Store.shared.clips.filter { $0.source == "OCR" }.prefix(maxItems))
        guard !clips.isEmpty else { HUD.show("No captures yet", "Press ⌃⌥S and drag over some text."); return }
        active = true
        model.clips = clips
        model.hovered = nil
        model.shown = false

        center = NSEvent.mouseLocation
        let p = panel ?? makePanel()
        p.setFrame(NSRect(x: center.x - size / 2, y: center.y - size / 2, width: size, height: size), display: true)
        p.orderFrontRegardless()
        withAnimation(.spring(response: 0.36, dampingFraction: 0.72)) { model.shown = true }

        let t = Timer(timeInterval: 1.0 / 60, repeats: true) { _ in track() }
        RunLoop.main.add(t, forMode: .common)
        timer = t

        // Clicks on the pie (our panel) → paste; clicks anywhere else → close.
        if let m = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown], handler: { e in
            guard e.window === panel else { return e }
            click()
            return nil
        }) { monitors.append(m) }
        if let m = NSEvent.addGlobalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown], handler: { _ in
            dismiss()
        }) { monitors.append(m) }

        // Esc closes (temporary global hotkey, only while the pie is open).
        HotKeys.actions[escID] = ({ Ring.dismiss() }, nil)
        RegisterEventHotKey(UInt32(kVK_Escape), 0, EventHotKeyID(signature: OSType(0x5A4F4F4D), id: escID),
                            GetApplicationEventTarget(), 0, &escRef)
    }

    static func track() {
        // Safety net in case the hotkey-release event is missed.
        if holding, !CGEventSource.flagsState(.combinedSessionState).contains([.maskControl, .maskAlternate]) {
            Log.write("keys up (fallback)")
            DispatchQueue.main.async { release() }
        }
        updateHover()
    }

    static func updateHover() {
        let m = NSEvent.mouseLocation
        let dx = m.x - center.x, dy = center.y - m.y // y-down like SwiftUI
        let dist = hypot(dx, dy)
        let n = model.clips.count
        var h: Int?
        if n > 0, dist > inner - 8, holding || dist < outer + pop + 20 {
            let step = 2 * CGFloat.pi / CGFloat(n)
            let a = atan2(dy, dx) + .pi / 2 // 0 = straight up, clockwise
            h = (Int((a / step).rounded()) % n + n) % n
        }
        if h != model.hovered {
            withAnimation(.spring(response: 0.24, dampingFraction: 0.68)) { model.hovered = h }
            if h != nil { NSHapticFeedbackManager.defaultPerformer.perform(.alignment, performanceTime: .now) }
        }
    }

    static func click() {
        updateHover()
        guard let h = model.hovered, model.clips.indices.contains(h),
              let idx = Store.shared.clips.firstIndex(where: { $0.id == model.clips[h].id }) else {
            dismiss() // clicked the centre or a corner
            return
        }
        dismiss()
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) { Store.shared.paste(idx) }
    }

    static func dismiss() {
        guard active else { return }
        active = false
        holding = false
        timer?.invalidate()
        timer = nil
        monitors.forEach { NSEvent.removeMonitor($0) }
        monitors = []
        if let r = escRef { UnregisterEventHotKey(r); escRef = nil }
        HotKeys.actions[escID] = nil

        withAnimation(.easeIn(duration: 0.14)) { model.shown = false }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.16) { if !active { panel?.orderOut(nil) } }
    }

    private static func makePanel() -> NSPanel {
        let p = NSPanel(contentRect: NSRect(x: 0, y: 0, width: size, height: size),
                        styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        p.level = .popUpMenu
        p.isOpaque = false
        p.backgroundColor = .clear
        p.hasShadow = false
        p.ignoresMouseEvents = false // we take clicks; non-activating so the target app keeps focus
        p.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        p.contentView = NSHostingView(rootView: RingView())
        panel = p
        return p
    }
}

// MARK: - Donut slice shape

/// An annular sector centred in its rect, with a constant-width gap on each side.
struct DonutSlice: Shape {
    var mid: CGFloat        // centre angle (radians, y-down, clockwise)
    var span: CGFloat       // angular width of the slice
    var inner: CGFloat
    var outer: CGFloat
    var gap: CGFloat

    func path(in rect: CGRect) -> Path {
        let c = CGPoint(x: rect.midX, y: rect.midY)
        var p = Path()
        if span >= 2 * .pi - 0.001 { // single capture → full ring
            p.addEllipse(in: CGRect(x: c.x - outer, y: c.y - outer, width: outer * 2, height: outer * 2))
            p.addEllipse(in: CGRect(x: c.x - inner, y: c.y - inner, width: inner * 2, height: inner * 2))
            return p.normalized(eoFill: true)
        }
        let go = gap / outer, gi = gap / inner
        let s = mid - span / 2, e = mid + span / 2
        p.addArc(center: c, radius: outer, startAngle: .radians(s + go), endAngle: .radians(e - go), clockwise: false)
        p.addArc(center: c, radius: inner, startAngle: .radians(e - gi), endAngle: .radians(s + gi), clockwise: true)
        p.closeSubpath()
        return p
    }
}

// MARK: - Glass helpers (real Liquid Glass on macOS 26, material fallback before)

extension View {
    /// Draws glass in `shape` *behind* this view's content, so text stays on top.
    @ViewBuilder func glass<S: Shape>(_ shape: S, tint: Color? = nil) -> some View {
        if #available(macOS 26, *) {
            self.glassEffect(tint.map { Glass.regular.tint($0) } ?? .regular, in: shape)
        } else {
            self.background(shape.fill(tint ?? .clear))
                .background(.ultraThinMaterial, in: shape)
                .overlay(shape.stroke(.white.opacity(0.25), lineWidth: 0.5))
                .shadow(color: .black.opacity(0.2), radius: 8, y: 3)
        }
    }
}

struct GlassGroup<Content: View>: View {
    @ViewBuilder var content: Content
    var body: some View {
        if #available(macOS 26, *) { GlassEffectContainer(spacing: 0) { content } } else { content }
    }
}

// MARK: - Views

struct RingView: View {
    @ObservedObject var model = Ring.model

    var body: some View {
        GlassGroup {
            ZStack {
                ForEach(Array(model.clips.enumerated()), id: \.element.id) { i, clip in
                    SliceView(index: i, count: model.clips.count, clip: clip,
                              hovered: model.hovered == i, shown: model.shown)
                }
                centerDisc
            }
        }
        .frame(width: Ring.size, height: Ring.size)
        .scaleEffect(model.shown ? 1 : 0.55)
        .rotationEffect(.degrees(model.shown ? 0 : -25))
        .opacity(model.shown ? 1 : 0)
    }

    var centerDisc: some View {
        VStack(spacing: 4) {
            if let h = model.hovered, model.clips.indices.contains(h) {
                Text(model.clips[h].text)
                    .font(.system(size: 10.5, weight: .medium))
                    .lineLimit(5)
                    .multilineTextAlignment(.center)
                Text(Ring.holding ? "release to paste" : "click to paste")
                    .font(.system(size: 8.5, weight: .semibold)).foregroundStyle(.secondary)
            } else {
                Image(systemName: "text.viewfinder").font(.system(size: 18, weight: .medium))
                Text("\(model.clips.count) capture\(model.clips.count == 1 ? "" : "s")\nesc to close")
                    .font(.system(size: 8.5, weight: .semibold)).foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
            }
        }
        .foregroundStyle(.primary)
        .padding(16)
        .frame(width: (Ring.inner - 8) * 2, height: (Ring.inner - 8) * 2)
        .glass(Circle())
    }
}

struct SliceView: View {
    let index: Int
    let count: Int
    let clip: Clip
    let hovered: Bool
    let shown: Bool

    var body: some View {
        let full = count == 1
        let mid = full ? -CGFloat.pi / 2 : Ring.midAngle(index, of: count)
        let span = 2 * CGFloat.pi / CGFloat(count)
        let labelR = (Ring.inner + Ring.outer) / 2
        let push = hovered && !full ? Ring.pop : 0
        // Label box: as wide as the slice allows at the label radius, never wider than the ring is thick.
        let labelW = min(Ring.outer - Ring.inner - 6, max(56, labelR * min(span, .pi) * 0.75))
        let lines = count <= 2 ? 4 : 3

        ZStack {
            Color.clear
            VStack(spacing: 2) {
                Text("\(index + 1)")
                    .font(.system(size: 9, weight: .heavy))
                    .foregroundStyle(hovered ? .primary : .secondary)
                Text(clip.text)
                    .font(.system(size: 10, weight: hovered ? .semibold : .medium))
                    .foregroundStyle(.primary)
                    .lineLimit(lines)
                    .multilineTextAlignment(.center)
                    .minimumScaleFactor(0.8)
            }
            .frame(width: labelW)
            .offset(x: cos(mid) * labelR, y: sin(mid) * labelR)
        }
        .frame(width: Ring.size, height: Ring.size)
        // Glass is drawn behind the ZStack's content, so the label sits on top of its slice.
        .glass(DonutSlice(mid: mid, span: span, inner: Ring.inner, outer: Ring.outer, gap: Ring.gap),
               tint: hovered ? Color.accentColor.opacity(0.6) : nil)
        .offset(x: cos(mid) * push, y: sin(mid) * push)
        .opacity(shown ? 1 : 0)
        .animation(.spring(response: 0.34, dampingFraction: 0.72).delay(Double(index) * 0.02), value: shown)
    }
}
