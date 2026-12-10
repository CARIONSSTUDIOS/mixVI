import GameController
import SwiftUI

// MARK: - Live GameController Tester Monitor

/// Polls the first connected extendedGamepad at 30 Hz ONLY while the Controls page
/// is visible and the game is not running, giving live stick/trigger/button feedback.
final class LivePadMonitor: ObservableObject {
    @Published var connected = false
    @Published var lsX: Float = 0
    @Published var lsY: Float = 0
    @Published var rsX: Float = 0
    @Published var rsY: Float = 0
    @Published var lt: Float = 0
    @Published var rt: Float = 0
    @Published var pressed: Set<String> = []

    private var timer: Timer?
    private let usbReader = XboxOneUSB.Reader()

    deinit {
        stop()
    }

    func updatePolling(paused: Bool) {
        if paused {
            stop()
        } else {
            start()
        }
    }

    func start() {
        guard timer == nil else { return }
        usbReader.start()
        poll()
        let t = Timer(timeInterval: 1.0 / 30.0, repeats: true) { [weak self] _ in
            self?.poll()
        }
        RunLoop.main.add(t, forMode: .common)
        timer = t
    }

    func stop() {
        usbReader.stop()
        timer?.invalidate()
        timer = nil
        if connected || !pressed.isEmpty || lsX != 0 || lsY != 0 || rsX != 0 || rsY != 0 || lt != 0 || rt != 0 {
            connected = false
            lsX = 0
            lsY = 0
            rsX = 0
            rsY = 0
            lt = 0
            rt = 0
            pressed = []
        }
    }

    private func poll() {
        if let gp = GCController.controllers().first?.extendedGamepad {
            connected = true
            lsX = gp.leftThumbstick.xAxis.value
            lsY = gp.leftThumbstick.yAxis.value
            rsX = gp.rightThumbstick.xAxis.value
            rsY = gp.rightThumbstick.yAxis.value
            lt = gp.leftTrigger.value
            rt = gp.rightTrigger.value

            var down: Set<String> = []
            if gp.buttonA.isPressed { down.insert("face_a") }
            if gp.buttonB.isPressed { down.insert("face_b") }
            if gp.buttonX.isPressed { down.insert("face_x") }
            if gp.buttonY.isPressed { down.insert("face_y") }
            if gp.leftShoulder.isPressed { down.insert("lb") }
            if gp.rightShoulder.isPressed { down.insert("rb") }
            if lt > 0.08 { down.insert("lt") }
            if rt > 0.08 { down.insert("rt") }
            if gp.leftThumbstickButton?.isPressed == true { down.insert("ls") }
            if gp.rightThumbstickButton?.isPressed == true { down.insert("rs") }
            if gp.dpad.up.isPressed || gp.dpad.down.isPressed || gp.dpad.left.isPressed || gp.dpad.right.isPressed {
                down.insert("dpad")
            }
            if gp.buttonOptions?.isPressed == true { down.insert("view") }
            if gp.buttonMenu.isPressed { down.insert("menu") }
            if down != pressed { pressed = down }
            return
        }

        if let usb = usbReader.state {
            connected = true
            lsX = usb.lsX
            lsY = usb.lsY
            rsX = usb.rsX
            rsY = usb.rsY
            lt = usb.lt
            rt = usb.rt
            if usb.pressed != pressed { pressed = usb.pressed }
            return
        }

        if connected || !pressed.isEmpty || lsX != 0 || lsY != 0 || rsX != 0 || rsY != 0 || lt != 0 || rt != 0 {
            connected = false
            lsX = 0
            lsY = 0
            rsX = 0
            rsY = 0
            lt = 0
            rt = 0
            pressed = []
        }
    }
}

// MARK: - Control Spec Data

private struct ControlSpec: Identifiable {
    let id: String
    let label: String
    let onFoot: String
    let driving: String
    var tint: Color?

    func command(for layer: ControlLayer) -> String {
        switch layer {
        case .onFoot: onFoot
        case .driving: driving
        }
    }
}

private enum DeviceBindings {
    static func specs(for kind: ControllerVisualKind) -> [String: ControlSpec] {
        let isPS = (kind == .dualsense || kind == .dualshock4)
        let isPS5 = (kind == .dualsense)
        let hasShare = (kind == .xboxSeries)

        var dict: [String: ControlSpec] = [:]
        func add(_ id: String, _ label: String, onFoot: String, driving: String, tint: Color? = nil) {
            dict[id] = ControlSpec(id: id, label: label, onFoot: onFoot, driving: driving, tint: tint)
        }

        if kind == .keyboardMouse {
            add("k_esc", "Esc / P", onFoot: "Pause Map · Free Mouse", driving: "Pause Map · Free Mouse")
            add("k_backtick", "` (Backtick)", onFoot: "Resync On-Foot/Car Layer", driving: "Resync On-Foot/Car Layer")
            add("k_tab", "Tab", onFoot: "Weapon Wheel", driving: "Switch Drive-by Weapon")
            add("k_q", "Q", onFoot: "Take Cover", driving: "Radio Station")
            add("k_w", "W", onFoot: "Move Forward", driving: "Throttle / Accelerate")
            add("k_e", "E", onFoot: "Interact", driving: "Horn")
            add("k_r", "R", onFoot: "Reload / Melee", driving: "Cinematic / Reload")
            add("k_t", "T", onFoot: "Quick Phone", driving: "Quick Phone")
            add("k_f", "F", onFoot: "Enter Vehicle", driving: "Exit Vehicle")
            add("k_g", "G", onFoot: "Throw / Context Left", driving: "Throw / Context Left")
            add("k_h", "H", onFoot: "Headlight / Action", driving: "Headlights")
            add("k_shift", "Left Shift", onFoot: "Sprint", driving: "Lean Forward (Bike/Air)")
            add("k_a", "A", onFoot: "Strafe Left", driving: "Steer Left")
            add("k_s", "S", onFoot: "Move Back", driving: "Brake / Reverse")
            add("k_d", "D", onFoot: "Strafe Right", driving: "Steer Right")
            add("k_z", "Z", onFoot: "Expand Radar", driving: "Expand Radar")
            add("k_x", "X", onFoot: "Action", driving: "Duck in Vehicle")
            add("k_ctrl", "Ctrl", onFoot: "Crouch / Stealth", driving: "Pitch Back (Bike/Air)")
            add("k_c", "C", onFoot: "Look Behind", driving: "Look Behind")
            add("k_v", "V", onFoot: "Camera View", driving: "Camera View")
            add("k_m", "M", onFoot: "Interaction Menu", driving: "Interaction Menu")
            add("k_alt", "Alt", onFoot: "Character Wheel", driving: "Character Wheel")
            add("k_space", "Space", onFoot: "Jump / Climb", driving: "Handbrake")
            add("k_enter", "Enter", onFoot: "Confirm / Select", driving: "Confirm / Select")
            add("k_arrows", "Arrows", onFoot: "Phone / Menu Nav", driving: "Phone / Menu Nav")
            add("m_left", "Left Click", onFoot: "Fire / Punch", driving: "Drive-by Fire")
            add("m_right", "Right Click", onFoot: "Aim", driving: "Drive-by Aim")
            add("m_move", "Mouse Move", onFoot: "Look / Camera", driving: "Camera Look / Aim")
            return dict
        }

        // Gamepad specs (PlayStation vs Xbox)
        add("lt", isPS ? "L2" : "LT", onFoot: "Aim", driving: "Brake / Reverse")
        add("lb", isPS ? "L1" : "LB", onFoot: "Weapon Wheel", driving: "Drive-by Aim")
        add("rt", isPS ? "R2" : "RT", onFoot: "Fire / Punch", driving: "Throttle")
        add("rb", isPS ? "R1" : "RB", onFoot: "Cover", driving: "Handbrake / Drive-by Fire")
        add("ls", isPS ? "L3 / LS" : "LS", onFoot: "Move · Crouch (Click)", driving: "Steer · Horn (Click)")
        add("rs", isPS ? "R3 / RS" : "RS", onFoot: "Camera · Look Behind", driving: "Camera · Look Behind")
        add("dpad", "D-Pad", onFoot: "Up: Phone · Left/Right: Nav", driving: "Left: Radio · Right: Lights")
        add("view", isPS5 ? "Create" : (isPS ? "Share" : "View"), onFoot: "Camera View", driving: "Camera View")
        add("menu", isPS ? "Options" : "Menu", onFoot: "Pause / Map", driving: "Pause / Map")
        if hasShare {
            add("share", "Share", onFoot: "System Capture", driving: "System Capture")
        }

        if isPS {
            let triColor: Color = isPS5 ? .white.opacity(0.92) : Color(red: 0.25, green: 0.85, blue: 0.55)
            let cirColor: Color = isPS5 ? .white.opacity(0.92) : Color(red: 0.95, green: 0.38, blue: 0.38)
            let crsColor: Color = isPS5 ? .white.opacity(0.92) : Color(red: 0.42, green: 0.68, blue: 1.0)
            let sqColor: Color = isPS5 ? .white.opacity(0.92) : Color(red: 0.95, green: 0.48, blue: 0.78)
            add("face_y", "△", onFoot: "Enter / Exit Vehicle", driving: "Exit Vehicle", tint: triColor)
            add("face_b", "○", onFoot: "Reload / Melee", driving: "Cinematic Camera", tint: cirColor)
            add("face_a", "✕", onFoot: "Sprint / Confirm", driving: "Sprint / Duck", tint: crsColor)
            add("face_x", "□", onFoot: "Jump / Climb", driving: "Switch Weapon", tint: sqColor)
        } else {
            add("face_y", "Y", onFoot: "Enter / Exit Vehicle", driving: "Exit Vehicle", tint: Color(red: 0.98, green: 0.78, blue: 0.24))
            add("face_b", "B", onFoot: "Reload / Melee", driving: "Cinematic Camera", tint: Color(red: 0.94, green: 0.34, blue: 0.34))
            add("face_a", "A", onFoot: "Sprint / Confirm", driving: "Sprint / Duck", tint: Color(red: 0.28, green: 0.82, blue: 0.44))
            add("face_x", "X", onFoot: "Jump / Climb", driving: "Switch Weapon", tint: Color(red: 0.32, green: 0.62, blue: 0.98))
        }
        return dict
    }
}

// MARK: - Interactive Preview & Live Tester Card

struct ControllerPreviewCard: View {
    let kind: ControllerVisualKind
    let isAutoDetected: Bool
    let detectedName: String?
    let deadzone: Double
    let paused: Bool
    let accent: Color
    @Binding var layer: ControlLayer

    @StateObject private var monitor = LivePadMonitor()
    @State private var hoveredID: String?
    @State private var pinnedID: String?

    private var activeID: String? { hoveredID ?? pinnedID }

    var body: some View {
        let specs = DeviceBindings.specs(for: kind)
        VStack(alignment: .leading, spacing: 14) {
            // Card header + layer toggle
            HStack(alignment: .center, spacing: 10) {
                Image(systemName: kind.symbol)
                    .font(.title3)
                    .foregroundStyle(accent)
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 8) {
                        Text(kind.title).font(.headline)
                        Text(badgeText)
                            .font(.caption2.weight(.semibold))
                            .padding(.horizontal, 7)
                            .padding(.vertical, 2)
                            .background(accent.opacity(0.22), in: Capsule())
                            .overlay(Capsule().strokeBorder(accent.opacity(0.5)))
                            .foregroundStyle(.white.opacity(0.95))
                    }
                    Text(kind.subtitle)
                        .font(.caption)
                        .foregroundStyle(.white.opacity(0.68))
                }
                Spacer()
                Picker("", selection: $layer) {
                    ForEach(ControlLayer.allCases) { mode in
                        Text(mode.title).tag(mode)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .frame(width: 170)
            }

            // Stage
            Group {
                if kind == .keyboardMouse {
                    keyboardMouseStage(specs: specs)
                } else {
                    gamepadStage(specs: specs)
                }
            }
            .padding(14)
            .background(.black.opacity(0.32), in: RoundedRectangle(cornerRadius: 16))
            .overlay(RoundedRectangle(cornerRadius: 16).strokeBorder(.white.opacity(0.12)))

            // Live controller axis & trigger readout strip when a physical pad is active
            if kind != .keyboardMouse && monitor.connected {
                liveTesterStrip
            }

            // Footer command inspector
            inspectorBar(specs: specs)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .card()
        .onAppear { monitor.updatePolling(paused: paused) }
        .onDisappear { monitor.stop() }
        .onChange(of: paused) { _, isPaused in
            monitor.updatePolling(paused: isPaused)
        }
        .onChange(of: kind) { _, _ in
            hoveredID = nil
            pinnedID = nil
        }
    }

    private var badgeText: String {
        if isAutoDetected {
            if let detectedName, !detectedName.isEmpty {
                return "Auto · \(detectedName)"
            }
            return "Auto · No pad connected"
        }
        return "Selected"
    }

    private var liveTesterStrip: some View {
        HStack(spacing: 12) {
            HStack(spacing: 6) {
                Circle().fill(.green).frame(width: 7, height: 7)
                Text("LIVE TESTER")
                    .font(.caption2.weight(.bold).monospaced())
                    .foregroundStyle(.green)
            }
            Text(String(format: "LS (%.2f, %.2f)", monitor.lsX, monitor.lsY))
                .font(.caption2.monospacedDigit())
                .foregroundStyle(.white.opacity(0.82))
            Text(String(format: "RS (%.2f, %.2f)", monitor.rsX, monitor.rsY))
                .font(.caption2.monospacedDigit())
                .foregroundStyle(.white.opacity(0.82))
            Spacer()
            Text(String(format: "LT %3.0f%%  RT %3.0f%%", monitor.lt * 100, monitor.rt * 100))
                .font(.caption2.monospacedDigit())
                .foregroundStyle(.white.opacity(0.9))
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(.black.opacity(0.28), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(.green.opacity(0.32)))
    }

    private func inspectorBar(specs: [String: ControlSpec]) -> some View {
        let inspectedID = activeID ?? monitor.pressed.sorted().first
        return HStack(spacing: 10) {
            if let id = inspectedID, let spec = specs[id] {
                Text(spec.label)
                    .font(.caption.weight(.bold).monospaced())
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background((spec.tint ?? accent).opacity(0.28), in: RoundedRectangle(cornerRadius: 6))
                    .foregroundStyle(.white)
                HStack(spacing: 14) {
                    Label("On foot: \(spec.onFoot)", systemImage: "figure.walk")
                        .font(.caption)
                        .foregroundStyle(layer == .onFoot ? .white : .white.opacity(0.65))
                    Label("Driving: \(spec.driving)", systemImage: "car.fill")
                        .font(.caption)
                        .foregroundStyle(layer == .driving ? .white : .white.opacity(0.65))
                }
                .lineLimit(1)
            } else {
                Image(systemName: "hand.point.up.left.fill")
                    .font(.caption)
                    .foregroundStyle(.white.opacity(0.55))
                Text(monitor.connected
                    ? "Press any button/trigger or move sticks to test live, or hover/click any label."
                    : "Hover or click any button or key above to inspect both On-Foot and Driving commands.")
                    .font(.caption)
                    .foregroundStyle(.white.opacity(0.65))
            }
            Spacer()
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 7)
        .background(.black.opacity(0.26), in: RoundedRectangle(cornerRadius: 10))
    }

    private func togglePin(_ id: String) {
        pinnedID = (pinnedID == id) ? nil : id
    }

    private func isHighlighted(_ id: String) -> Bool {
        activeID == id || (kind != .keyboardMouse && monitor.pressed.contains(id))
    }

    // MARK: - Gamepad Stage

    private func gamepadStage(specs: [String: ControlSpec]) -> some View {
        let leftOrder = ["lt", "lb", "ls", "dpad", "view"]
        let rightOrder = ["rt", "rb", "face_y", "face_b", "face_a", "face_x", "rs", "menu"] + (specs["share"] != nil ? ["share"] : [])

        return ViewThatFits(in: .horizontal) {
            HStack(alignment: .center, spacing: 14) {
                calloutColumn(ids: leftOrder, specs: specs, trailingAlign: true)
                gamepadSilhouette(specs: specs)
                    .frame(width: 276, height: 192)
                calloutColumn(ids: rightOrder, specs: specs, trailingAlign: false)
            }
            .frame(maxWidth: .infinity)

            VStack(spacing: 12) {
                gamepadSilhouette(specs: specs)
                    .frame(width: 276, height: 192)
                HStack(alignment: .top, spacing: 12) {
                    calloutColumn(ids: leftOrder, specs: specs, trailingAlign: false)
                    calloutColumn(ids: rightOrder, specs: specs, trailingAlign: false)
                }
            }
            .frame(maxWidth: .infinity)
        }
    }

    private func calloutColumn(ids: [String], specs: [String: ControlSpec], trailingAlign: Bool) -> some View {
        VStack(alignment: trailingAlign ? .trailing : .leading, spacing: 5) {
            ForEach(ids, id: \.self) { id in
                if let spec = specs[id] {
                    let active = isHighlighted(id)
                    let badgeTint = spec.tint ?? accent
                    Button {
                        togglePin(id)
                    } label: {
                        HStack(spacing: 6) {
                            if !trailingAlign {
                                Text(spec.label)
                                    .font(.caption2.weight(.bold).monospaced())
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 2)
                                    .background(badgeTint.opacity(active ? 0.85 : 0.25), in: RoundedRectangle(cornerRadius: 5))
                                    .foregroundStyle(.white)
                            }
                            Text(spec.command(for: layer))
                                .font(.caption2)
                                .foregroundStyle(active ? .white : .white.opacity(0.84))
                                .lineLimit(1)
                            if trailingAlign {
                                Text(spec.label)
                                    .font(.caption2.weight(.bold).monospaced())
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 2)
                                    .background(badgeTint.opacity(active ? 0.85 : 0.25), in: RoundedRectangle(cornerRadius: 5))
                                    .foregroundStyle(.white)
                            }
                        }
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(active ? .white.opacity(0.14) : .clear, in: RoundedRectangle(cornerRadius: 6))
                    }
                    .buttonStyle(.plain)
                    .onHover { over in hoveredID = over ? id : (hoveredID == id ? nil : hoveredID) }
                }
            }
        }
        .frame(maxWidth: 195, alignment: trailingAlign ? .trailing : .leading)
    }

    @ViewBuilder
    private func gamepadSilhouette(specs: [String: ControlSpec]) -> some View {
        let isPS5 = (kind == .dualsense)
        let isPS4 = (kind == .dualshock4)
        let isPS = isPS5 || isPS4

        ZStack {
            // Triggers L2/LT & R2/RT with analog live fill
            triggerCap(id: "lt", label: specs["lt"]?.label ?? "LT", value: monitor.lt)
                .offset(x: -76, y: -74)
            triggerCap(id: "rt", label: specs["rt"]?.label ?? "RT", value: monitor.rt)
                .offset(x: 76, y: -74)

            // Bumpers L1/LB & R1/RB completely clear above shell top edge
            bumperCap(id: "lb", label: specs["lb"]?.label ?? "LB")
                .offset(x: -76, y: -56)
            bumperCap(id: "rb", label: specs["rb"]?.label ?? "RB")
                .offset(x: 76, y: -56)

            // Main controller body shape
            ControllerShellShape(isPS: isPS)
                .fill(
                    LinearGradient(
                        colors: isPS5
                            ? [Color(white: 0.90), Color(white: 0.74)]
                            : (isPS4
                                ? [Color(white: 0.24), Color(white: 0.14)]
                                : [Color(white: 0.20), Color(white: 0.11)]),
                        startPoint: .top,
                        endPoint: .bottom
                    )
                )
                .overlay(
                    ControllerShellShape(isPS: isPS)
                        .strokeBorder(.white.opacity(isPS5 ? 0.55 : 0.24), lineWidth: 1.2)
                )
                .shadow(color: .black.opacity(0.45), radius: 10, y: 5)
                .frame(width: 240, height: 128)
                .offset(y: 12)

            // DualSense inner trim + narrower touchpad, or DualShock 4 narrower touchpad
            if isPS5 {
                DualSenseCenterTrim()
                    .fill(Color(white: 0.11))
                    .frame(width: 108, height: 84)
                    .offset(y: 26)

                TouchpadTrapezoid()
                    .fill(Color(white: 0.94))
                    .overlay(TouchpadTrapezoid().strokeBorder(Color(red: 0.28, green: 0.62, blue: 1.0).opacity(0.85), lineWidth: 1.6))
                    .frame(width: 60, height: 30)
                    .offset(y: -14)
            } else if isPS4 {
                RoundedRectangle(cornerRadius: 6)
                    .fill(Color(white: 0.10))
                    .overlay(
                        VStack(spacing: 0) {
                            Capsule()
                                .fill(Color(red: 0.25, green: 0.65, blue: 1.0).opacity(0.85))
                                .frame(width: 44, height: 3)
                                .padding(.top, 2)
                            Spacer()
                        }
                    )
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(.white.opacity(0.2), lineWidth: 1))
                    .frame(width: 60, height: 30)
                    .offset(y: -14)
            } else {
                // Xbox Nexus glowing badge
                Circle()
                    .fill(Color(white: 0.14))
                    .overlay(Circle().strokeBorder(.white.opacity(0.75), lineWidth: 1.4))
                    .overlay(
                        Image(systemName: "xmark")
                            .font(.system(size: 8, weight: .bold))
                            .foregroundStyle(.white.opacity(0.85))
                    )
                    .frame(width: 20, height: 20)
                    .offset(y: -16)
            }

            // Center utility pills positioned clear of touchpad, D-Pad & face buttons
            if isPS {
                pillButton(id: "view", label: isPS5 ? "Create" : "Share", lightSurface: false, compact: true)
                    .offset(x: -44, y: -22)
                pillButton(id: "menu", label: "Opt", lightSurface: false, compact: true)
                    .offset(x: 44, y: -22)
                Circle()
                    .fill(Color(white: 0.18))
                    .overlay(Circle().strokeBorder(.white.opacity(0.35), lineWidth: 1))
                    .frame(width: 14, height: 14)
                    .offset(y: 18)
            } else {
                pillButton(id: "view", label: "⧉", lightSurface: false, compact: false)
                    .offset(x: -20, y: 2)
                pillButton(id: "menu", label: "☰", lightSurface: false, compact: false)
                    .offset(x: 20, y: 2)
                if specs["share"] != nil {
                    pillButton(id: "share", label: "↑", lightSurface: false, compact: false)
                        .offset(y: 16)
                }
            }

            // Sticks (with live position & deadzone ring) + D-Pad
            if isPS {
                thumbstick(id: "ls", label: "LS", size: 30, x: monitor.lsX, y: monitor.lsY)
                    .offset(x: -38, y: 26)
                thumbstick(id: "rs", label: "RS", size: 30, x: monitor.rsX, y: monitor.rsY)
                    .offset(x: 38, y: 26)
                dpadWidget(id: "dpad", style: .playstation, lightSurface: isPS5)
                    .offset(x: -78, y: -2)
            } else {
                thumbstick(id: "ls", label: "LS", size: 32, x: monitor.lsX, y: monitor.lsY)
                    .offset(x: -74, y: -4)
                thumbstick(id: "rs", label: "RS", size: 32, x: monitor.rsX, y: monitor.rsY)
                    .offset(x: 40, y: 26)
                dpadWidget(
                    id: "dpad",
                    style: kind == .xboxSeries ? .xboxSeriesHybrid : .xboxOneCross,
                    lightSurface: false
                )
                .offset(x: -42, y: 26)
            }

            // 4 Face Buttons diamond (clear of Options pill & edges)
            let faceCenterX: CGFloat = 78
            let faceCenterY: CGFloat = -2
            faceButton(id: "face_y", spec: specs["face_y"])
                .offset(x: faceCenterX, y: faceCenterY - 15)
            faceButton(id: "face_b", spec: specs["face_b"])
                .offset(x: faceCenterX + 15, y: faceCenterY)
            faceButton(id: "face_a", spec: specs["face_a"])
                .offset(x: faceCenterX, y: faceCenterY + 15)
            faceButton(id: "face_x", spec: specs["face_x"])
                .offset(x: faceCenterX - 15, y: faceCenterY)
        }
    }

    private func triggerCap(id: String, label: String, value: Float) -> some View {
        let active = isHighlighted(id)
        let fillFrac = CGFloat(max(0, min(1, value)))
        return Button { togglePin(id) } label: {
            ZStack(alignment: .leading) {
                RoundedRectangle(cornerRadius: 4)
                    .fill(Color(white: 0.24))
                if fillFrac > 0.01 {
                    RoundedRectangle(cornerRadius: 4)
                        .fill(accent.opacity(0.85))
                        .frame(width: 36 * fillFrac)
                } else if active {
                    RoundedRectangle(cornerRadius: 4)
                        .fill(accent)
                }
                Text(label)
                    .font(.system(size: 9, weight: .bold, design: .monospaced))
                    .foregroundStyle(.white)
                    .frame(width: 36, height: 14)
            }
            .frame(width: 36, height: 14)
            .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(.white.opacity(active ? 0.9 : 0.3)))
        }
        .buttonStyle(.plain)
        .onHover { over in hoveredID = over ? id : (hoveredID == id ? nil : hoveredID) }
    }

    private func bumperCap(id: String, label: String) -> some View {
        let active = isHighlighted(id)
        return Button { togglePin(id) } label: {
            Text(label)
                .font(.system(size: 9, weight: .bold, design: .monospaced))
                .foregroundStyle(.white)
                .frame(width: 44, height: 13)
                .background(active ? accent : Color(white: 0.30), in: Capsule())
                .overlay(Capsule().strokeBorder(.white.opacity(active ? 0.9 : 0.35)))
        }
        .buttonStyle(.plain)
        .onHover { over in hoveredID = over ? id : (hoveredID == id ? nil : hoveredID) }
    }

    private func pillButton(id: String, label: String, lightSurface: Bool, compact: Bool) -> some View {
        let active = isHighlighted(id)
        return Button { togglePin(id) } label: {
            Text(label)
                .font(.system(size: compact ? 6.5 : 7.5, weight: .bold))
                .foregroundStyle(lightSurface && !active ? .black : .white)
                .padding(.horizontal, compact ? 3 : 4)
                .frame(minWidth: 14, minHeight: 11)
                .background(active ? accent : Color(white: 0.26), in: Capsule())
                .overlay(Capsule().strokeBorder(.white.opacity(active ? 0.9 : 0.35)))
        }
        .buttonStyle(.plain)
        .onHover { over in hoveredID = over ? id : (hoveredID == id ? nil : hoveredID) }
    }

    private func thumbstick(id: String, label: String, size: CGFloat, x: Float, y: Float) -> some View {
        let active = isHighlighted(id)
        let mag = hypot(Double(x), Double(y))
        let pastDeadzone = monitor.connected && mag > deadzone
        let dx = CGFloat(x) * 7.5
        let dy = CGFloat(-y) * 7.5
        let dzDiameter = max(6, size * CGFloat(min(0.95, deadzone * 1.8)))

        return Button { togglePin(id) } label: {
            ZStack {
                Circle()
                    .fill(Color(white: 0.08))
                    .frame(width: size + 8, height: size + 8)
                Circle()
                    .strokeBorder(accent.opacity(monitor.connected ? 0.45 : 0.18), lineWidth: 1)
                    .frame(width: dzDiameter, height: dzDiameter)
                Circle()
                    .fill(
                        RadialGradient(
                            colors: [Color(white: 0.34), Color(white: 0.14)],
                            center: .topLeading,
                            startRadius: 2,
                            endRadius: size * 0.7
                        )
                    )
                    .frame(width: size, height: size)
                    .overlay(
                        Circle().strokeBorder(
                            (active || pastDeadzone) ? accent : .white.opacity(0.38),
                            lineWidth: (active || pastDeadzone) ? 2.2 : 1
                        )
                    )
                    .overlay(
                        Text(label)
                            .font(.system(size: 8, weight: .bold, design: .monospaced))
                            .foregroundStyle(.white.opacity(0.85))
                    )
                    .offset(x: dx, y: dy)
            }
        }
        .buttonStyle(.plain)
        .onHover { over in hoveredID = over ? id : (hoveredID == id ? nil : hoveredID) }
    }

    private enum DPadStyle {
        case xboxOneCross
        case xboxSeriesHybrid
        case playstation
    }

    private func dpadWidget(id: String, style: DPadStyle, lightSurface: Bool) -> some View {
        let active = isHighlighted(id)
        return Button { togglePin(id) } label: {
            ZStack {
                if style == .xboxSeriesHybrid {
                    Circle()
                        .fill(Color(white: 0.16))
                        .overlay(Circle().strokeBorder(active ? accent : .white.opacity(0.35), lineWidth: active ? 2 : 1))
                        .frame(width: 30, height: 30)
                }
                if style == .playstation {
                    RoundedRectangle(cornerRadius: 3)
                        .fill(Color(white: lightSurface ? 0.96 : 0.25))
                        .overlay(RoundedRectangle(cornerRadius: 3).strokeBorder(active ? accent : .black.opacity(0.35), lineWidth: active ? 1.8 : 0.8))
                        .frame(width: 9, height: 26)
                    RoundedRectangle(cornerRadius: 3)
                        .fill(Color(white: lightSurface ? 0.96 : 0.25))
                        .overlay(RoundedRectangle(cornerRadius: 3).strokeBorder(active ? accent : .black.opacity(0.35), lineWidth: active ? 1.8 : 0.8))
                        .frame(width: 26, height: 9)
                } else {
                    RoundedRectangle(cornerRadius: 2)
                        .fill(Color(white: 0.26))
                        .frame(width: 8, height: 24)
                    RoundedRectangle(cornerRadius: 2)
                        .fill(Color(white: 0.26))
                        .frame(width: 24, height: 8)
                }
            }
            .overlay(
                Circle()
                    .strokeBorder(active ? accent : .clear, lineWidth: 2)
                    .frame(width: 32, height: 32)
            )
        }
        .buttonStyle(.plain)
        .onHover { over in hoveredID = over ? id : (hoveredID == id ? nil : hoveredID) }
    }

    private func faceButton(id: String, spec: ControlSpec?) -> some View {
        let active = isHighlighted(id)
        let glyph = spec?.label ?? "?"
        let tint = spec?.tint ?? .white
        return Button { togglePin(id) } label: {
            Circle()
                .fill(active ? tint.opacity(0.95) : Color(white: 0.12))
                .frame(width: 16, height: 16)
                .overlay(
                    Circle().strokeBorder(active ? .white : tint.opacity(0.85), lineWidth: active ? 1.8 : 1.1)
                )
                .overlay(
                    Text(glyph)
                        .font(.system(size: 8.5, weight: .bold))
                        .foregroundStyle(active ? .black : tint)
                )
        }
        .buttonStyle(.plain)
        .onHover { over in hoveredID = over ? id : (hoveredID == id ? nil : hoveredID) }
    }

    // MARK: - Keyboard & Mouse Stage

    private func keyboardMouseStage(specs: [String: ControlSpec]) -> some View {
        ViewThatFits(in: .horizontal) {
            HStack(alignment: .center, spacing: 14) {
                keyboardView(specs: specs)
                mouseView(specs: specs)
                    .frame(width: 146)
            }
            .frame(maxWidth: .infinity)

            VStack(spacing: 12) {
                keyboardView(specs: specs)
                mouseView(specs: specs)
                    .frame(maxWidth: .infinity)
            }
        }
    }

    private func keyboardView(specs: [String: ControlSpec]) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            // Top strip
            HStack(spacing: 5) {
                keyCap("Esc", short: shortCmd(specs["k_esc"], "Pause"), id: "k_esc", specs: specs, width: 42)
                keyCap("`", short: "Resync", id: "k_backtick", specs: specs, width: 40)
                Spacer(minLength: 4)
                keyCap("Arrows", short: "Phone/UI", id: "k_arrows", specs: specs, width: 62)
                keyCap("Enter", short: "Select", id: "k_enter", specs: specs, width: 52)
            }
            // Q W E R T row
            HStack(spacing: 5) {
                keyCap("Tab", short: layer == .onFoot ? "Wheel" : "Weapon", id: "k_tab", specs: specs, width: 42)
                keyCap("Q", short: layer == .onFoot ? "Cover" : "Radio", id: "k_q", specs: specs, width: 42)
                keyCap("W", short: layer == .onFoot ? "Forward" : "Throttle", id: "k_w", specs: specs, width: 46, primary: true)
                keyCap("E", short: layer == .onFoot ? "Interact" : "Horn", id: "k_e", specs: specs, width: 42)
                keyCap("R", short: layer == .onFoot ? "Reload" : "Action", id: "k_r", specs: specs, width: 42)
                keyCap("T", short: "Phone", id: "k_t", specs: specs, width: 42)
            }
            // Home row
            HStack(spacing: 5) {
                keyCap("Shift", short: layer == .onFoot ? "Sprint" : "Lean", id: "k_shift", specs: specs, width: 44)
                keyCap("A", short: layer == .onFoot ? "Left" : "Steer L", id: "k_a", specs: specs, width: 42, primary: true)
                keyCap("S", short: layer == .onFoot ? "Back" : "Brake", id: "k_s", specs: specs, width: 44, primary: true)
                keyCap("D", short: layer == .onFoot ? "Right" : "Steer R", id: "k_d", specs: specs, width: 42, primary: true)
                keyCap("F", short: layer == .onFoot ? "Vehicle" : "Exit", id: "k_f", specs: specs, width: 42)
                keyCap("G", short: "Throw", id: "k_g", specs: specs, width: 40)
                keyCap("H", short: "Lights", id: "k_h", specs: specs, width: 40)
            }
            // Bottom Z X C V M row
            HStack(spacing: 5) {
                keyCap("Z", short: "Radar", id: "k_z", specs: specs, width: 40)
                keyCap("X", short: layer == .driving ? "Duck" : "Action", id: "k_x", specs: specs, width: 40)
                keyCap("C", short: "Behind", id: "k_c", specs: specs, width: 40)
                keyCap("V", short: "Camera", id: "k_v", specs: specs, width: 40)
                keyCap("M", short: "Menu", id: "k_m", specs: specs, width: 42)
            }
            // Modifiers + Space
            HStack(spacing: 5) {
                keyCap("Ctrl", short: layer == .onFoot ? "Crouch" : "Pitch", id: "k_ctrl", specs: specs, width: 48)
                keyCap("Alt", short: "Wheel", id: "k_alt", specs: specs, width: 44)
                keyCap("Space", short: layer == .onFoot ? "Jump" : "Brake", id: "k_space", specs: specs, width: 120)
            }
        }
        .padding(10)
        .background(Color(white: 0.11).opacity(0.85), in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(.white.opacity(0.16)))
    }

    private func shortCmd(_ spec: ControlSpec?, _ fallback: String) -> String {
        guard let text = spec?.command(for: layer) else { return fallback }
        return text.components(separatedBy: " ").first ?? fallback
    }

    private func keyCap(
        _ key: String,
        short: String,
        id: String,
        specs: [String: ControlSpec],
        width: CGFloat,
        primary: Bool = false
    ) -> some View {
        let active = isHighlighted(id)
        let fill: Color = active
            ? accent.opacity(0.55)
            : (primary ? accent.opacity(0.24) : Color(white: 0.21))
        let stroke: Color = active
            ? .white.opacity(0.95)
            : (primary ? accent.opacity(0.7) : .white.opacity(0.22))

        return Button { togglePin(id) } label: {
            VStack(spacing: 1) {
                Text(key)
                    .font(.system(size: 10, weight: .bold, design: .monospaced))
                    .foregroundStyle(.white)
                Text(short)
                    .font(.system(size: 8, weight: .medium))
                    .foregroundStyle(.white.opacity(active ? 1.0 : 0.72))
                    .lineLimit(1)
            }
            .frame(width: width, height: 32)
            .background(fill, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(stroke, lineWidth: active ? 1.5 : 1))
        }
        .buttonStyle(.plain)
        .onHover { over in hoveredID = over ? id : (hoveredID == id ? nil : hoveredID) }
    }

    private func mouseView(specs: [String: ControlSpec]) -> some View {
        VStack(spacing: 8) {
            ZStack {
                RoundedRectangle(cornerRadius: 38)
                    .fill(
                        LinearGradient(
                            colors: [Color(white: 0.22), Color(white: 0.12)],
                            startPoint: .top,
                            endPoint: .bottom
                        )
                    )
                    .overlay(RoundedRectangle(cornerRadius: 38).strokeBorder(.white.opacity(0.25), lineWidth: 1.2))
                    .frame(width: 96, height: 142)

                VStack(spacing: 0) {
                    HStack(spacing: 2) {
                        mouseButtonZone(id: "m_left", title: "LMB", spec: specs["m_left"], leftSide: true)
                        mouseButtonZone(id: "m_right", title: "RMB", spec: specs["m_right"], leftSide: false)
                    }
                    .frame(width: 90, height: 54)
                    .padding(.top, 4)

                    // Scroll wheel
                    Capsule()
                        .fill(Color(white: 0.42))
                        .frame(width: 6, height: 16)
                        .offset(y: -20)

                    // Body sensor move zone
                    Button { togglePin("m_move") } label: {
                        VStack(spacing: 3) {
                            Image(systemName: "scope")
                                .font(.caption)
                                .foregroundStyle(isHighlighted("m_move") ? accent : .white.opacity(0.75))
                            Text(layer == .onFoot ? "Look / Aim" : "Camera Look")
                                .font(.system(size: 9, weight: .semibold))
                                .foregroundStyle(.white.opacity(0.85))
                        }
                        .frame(width: 82, height: 52)
                        .background(
                            isHighlighted("m_move") ? accent.opacity(0.28) : .white.opacity(0.04),
                            in: RoundedRectangle(cornerRadius: 16)
                        )
                    }
                    .buttonStyle(.plain)
                    .onHover { over in hoveredID = over ? "m_move" : (hoveredID == "m_move" ? nil : hoveredID) }
                    .offset(y: -6)
                }
            }
        }
    }

    private func mouseButtonZone(id: String, title: String, spec: ControlSpec?, leftSide: Bool) -> some View {
        let active = isHighlighted(id)
        let cmd = spec?.command(for: layer) ?? title
        return Button { togglePin(id) } label: {
            VStack(spacing: 2) {
                Text(title)
                    .font(.system(size: 8.5, weight: .bold, design: .monospaced))
                    .foregroundStyle(.white.opacity(0.7))
                Text(cmd)
                    .font(.system(size: 8.5, weight: .semibold))
                    .foregroundStyle(.white)
                    .multilineTextAlignment(.center)
                    .lineLimit(2)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .padding(3)
            .background(
                active ? accent.opacity(0.45) : Color(white: 0.28).opacity(0.75),
                in: UnevenRoundedRectangle(
                    topLeadingRadius: leftSide ? 32 : 4,
                    bottomLeadingRadius: 6,
                    bottomTrailingRadius: 6,
                    topTrailingRadius: leftSide ? 4 : 32
                )
            )
            .overlay(
                UnevenRoundedRectangle(
                    topLeadingRadius: leftSide ? 32 : 4,
                    bottomLeadingRadius: 6,
                    bottomTrailingRadius: 6,
                    topTrailingRadius: leftSide ? 4 : 32
                )
                .strokeBorder(active ? .white : .white.opacity(0.2), lineWidth: active ? 1.4 : 0.8)
            )
        }
        .buttonStyle(.plain)
        .onHover { over in hoveredID = over ? id : (hoveredID == id ? nil : hoveredID) }
    }
}

// MARK: - Vector Controller Shapes

private struct ControllerShellShape: InsettableShape {
    let isPS: Bool
    var insetAmount: CGFloat = 0

    func inset(by amount: CGFloat) -> ControllerShellShape {
        var copy = self
        copy.insetAmount += amount
        return copy
    }

    func path(in rect: CGRect) -> Path {
        let r = rect.insetBy(dx: insetAmount, dy: insetAmount)
        let w = r.width
        let h = r.height
        let x0 = r.minX
        let y0 = r.minY

        var p = Path()
        if isPS {
            p.move(to: CGPoint(x: x0 + w * 0.24, y: y0 + h * 0.04))
            p.addLine(to: CGPoint(x: x0 + w * 0.76, y: y0 + h * 0.04))
            p.addCurve(
                to: CGPoint(x: x0 + w * 0.99, y: y0 + h * 0.72),
                control1: CGPoint(x: x0 + w * 0.92, y: y0 + h * 0.06),
                control2: CGPoint(x: x0 + w * 0.98, y: y0 + h * 0.42)
            )
            p.addCurve(
                to: CGPoint(x: x0 + w * 0.82, y: y0 + h * 0.98),
                control1: CGPoint(x: x0 + w * 0.99, y: y0 + h * 0.92),
                control2: CGPoint(x: x0 + w * 0.90, y: y0 + h * 1.00)
            )
            p.addCurve(
                to: CGPoint(x: x0 + w * 0.67, y: y0 + h * 0.68),
                control1: CGPoint(x: x0 + w * 0.76, y: y0 + h * 0.95),
                control2: CGPoint(x: x0 + w * 0.72, y: y0 + h * 0.74)
            )
            p.addLine(to: CGPoint(x: x0 + w * 0.33, y: y0 + h * 0.68))
            p.addCurve(
                to: CGPoint(x: x0 + w * 0.18, y: y0 + h * 0.98),
                control1: CGPoint(x: x0 + w * 0.28, y: y0 + h * 0.74),
                control2: CGPoint(x: x0 + w * 0.24, y: y0 + h * 0.95)
            )
            p.addCurve(
                to: CGPoint(x: x0 + w * 0.01, y: y0 + h * 0.72),
                control1: CGPoint(x: x0 + w * 0.10, y: y0 + h * 1.00),
                control2: CGPoint(x: x0 + w * 0.01, y: y0 + h * 0.92)
            )
            p.addCurve(
                to: CGPoint(x: x0 + w * 0.24, y: y0 + h * 0.04),
                control1: CGPoint(x: x0 + w * 0.02, y: y0 + h * 0.42),
                control2: CGPoint(x: x0 + w * 0.08, y: y0 + h * 0.06)
            )
            p.closeSubpath()
        } else {
            p.move(to: CGPoint(x: x0 + w * 0.26, y: y0 + h * 0.03))
            p.addQuadCurve(
                to: CGPoint(x: x0 + w * 0.50, y: y0 + h * 0.07),
                control: CGPoint(x: x0 + w * 0.38, y: y0 + h * 0.01)
            )
            p.addQuadCurve(
                to: CGPoint(x: x0 + w * 0.74, y: y0 + h * 0.03),
                control: CGPoint(x: x0 + w * 0.62, y: y0 + h * 0.01)
            )
            p.addCurve(
                to: CGPoint(x: x0 + w * 0.98, y: y0 + h * 0.74),
                control1: CGPoint(x: x0 + w * 0.92, y: y0 + h * 0.07),
                control2: CGPoint(x: x0 + w * 0.98, y: y0 + h * 0.44)
            )
            p.addCurve(
                to: CGPoint(x: x0 + w * 0.80, y: y0 + h * 0.98),
                control1: CGPoint(x: x0 + w * 0.98, y: y0 + h * 0.94),
                control2: CGPoint(x: x0 + w * 0.89, y: y0 + h * 1.00)
            )
            p.addCurve(
                to: CGPoint(x: x0 + w * 0.65, y: y0 + h * 0.70),
                control1: CGPoint(x: x0 + w * 0.73, y: y0 + h * 0.94),
                control2: CGPoint(x: x0 + w * 0.70, y: y0 + h * 0.74)
            )
            p.addLine(to: CGPoint(x: x0 + w * 0.35, y: y0 + h * 0.70))
            p.addCurve(
                to: CGPoint(x: x0 + w * 0.20, y: y0 + h * 0.98),
                control1: CGPoint(x: x0 + w * 0.30, y: y0 + h * 0.74),
                control2: CGPoint(x: x0 + w * 0.27, y: y0 + h * 0.94)
            )
            p.addCurve(
                to: CGPoint(x: x0 + w * 0.02, y: y0 + h * 0.74),
                control1: CGPoint(x: x0 + w * 0.11, y: y0 + h * 1.00),
                control2: CGPoint(x: x0 + w * 0.02, y: y0 + h * 0.94)
            )
            p.addCurve(
                to: CGPoint(x: x0 + w * 0.26, y: y0 + h * 0.03),
                control1: CGPoint(x: x0 + w * 0.02, y: y0 + h * 0.44),
                control2: CGPoint(x: x0 + w * 0.08, y: y0 + h * 0.07)
            )
            p.closeSubpath()
        }
        return p
    }
}

private struct TouchpadTrapezoid: InsettableShape {
    var insetAmount: CGFloat = 0

    func inset(by amount: CGFloat) -> TouchpadTrapezoid {
        var copy = self
        copy.insetAmount += amount
        return copy
    }

    func path(in rect: CGRect) -> Path {
        let r = rect.insetBy(dx: insetAmount, dy: insetAmount)
        var p = Path()
        p.move(to: CGPoint(x: r.minX + r.width * 0.04, y: r.minY + 4))
        p.addQuadCurve(to: CGPoint(x: r.maxX - r.width * 0.04, y: r.minY + 4), control: CGPoint(x: r.midX, y: r.minY))
        p.addLine(to: CGPoint(x: r.maxX - r.width * 0.12, y: r.maxY - 4))
        p.addQuadCurve(to: CGPoint(x: r.minX + r.width * 0.12, y: r.maxY - 4), control: CGPoint(x: r.midX, y: r.maxY))
        p.closeSubpath()
        return p
    }
}

private struct DualSenseCenterTrim: Shape {
    func path(in rect: CGRect) -> Path {
        var p = Path()
        p.move(to: CGPoint(x: rect.minX + rect.width * 0.12, y: rect.minY))
        p.addLine(to: CGPoint(x: rect.maxX - rect.width * 0.12, y: rect.minY))
        p.addQuadCurve(
            to: CGPoint(x: rect.maxX, y: rect.maxY),
            control: CGPoint(x: rect.maxX - rect.width * 0.04, y: rect.midY)
        )
        p.addLine(to: CGPoint(x: rect.minX, y: rect.maxY))
        p.addQuadCurve(
            to: CGPoint(x: rect.minX + rect.width * 0.12, y: rect.minY),
            control: CGPoint(x: rect.minX + rect.width * 0.04, y: rect.midY)
        )
        p.closeSubpath()
        return p
    }
}
