import AppKit
import Darwin
import Foundation
import QuartzCore

// Native macOS app wrapper for mixVI.
// Displays a single game-sized dark glass window with inline prewarm progress,
// keeps that window in place while Wine boots the title, and hands off
// seamlessly at the exact same frame when mix_metal.so attaches to the game's
// NSWindow and posts "org.mixvi.game.windowReady".

enum StageState {
    case waiting
    case active
    case done
    case failed
}

final class SleekProgressBar: NSView {
    private let trackLayer = CALayer()
    private let fillLayer = CAGradientLayer()
    private var fraction: Double = 0

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
        layer?.masksToBounds = false

        trackLayer.backgroundColor = NSColor(white: 1.0, alpha: 0.09).cgColor
        trackLayer.cornerRadius = 3.5
        layer?.addSublayer(trackLayer)

        fillLayer.colors = [
            NSColor(calibratedRed: 0.96, green: 0.45, blue: 0.71, alpha: 1.0).cgColor,
            NSColor(calibratedRed: 0.66, green: 0.33, blue: 0.97, alpha: 1.0).cgColor,
            NSColor(calibratedRed: 0.22, green: 0.74, blue: 0.97, alpha: 1.0).cgColor,
        ]
        fillLayer.startPoint = CGPoint(x: 0, y: 0.5)
        fillLayer.endPoint = CGPoint(x: 1, y: 0.5)
        fillLayer.cornerRadius = 3.5
        fillLayer.shadowColor = NSColor(calibratedRed: 0.85, green: 0.40, blue: 0.85, alpha: 1.0).cgColor
        fillLayer.shadowOpacity = 0.45
        fillLayer.shadowRadius = 6
        fillLayer.shadowOffset = .zero
        layer?.addSublayer(fillLayer)
    }

    required init?(coder: NSCoder) { fatalError() }

    override var intrinsicContentSize: NSSize {
        NSSize(width: NSView.noIntrinsicMetric, height: 7)
    }

    override func layout() {
        super.layout()
        trackLayer.frame = bounds
        updateFillFrame(animated: false)
    }

    func setProgress(_ percent: Double) {
        let clamped = max(0.0, min(100.0, percent)) / 100.0
        guard abs(clamped - fraction) > 0.001 else { return }
        fraction = clamped
        updateFillFrame(animated: true)
    }

    private func updateFillFrame(animated: Bool) {
        let targetWidth = bounds.width * CGFloat(fraction)
        let targetRect = CGRect(x: 0, y: 0, width: targetWidth, height: bounds.height)
        if animated {
            CATransaction.begin()
            CATransaction.setAnimationDuration(0.22)
            CATransaction.setAnimationTimingFunction(CAMediaTimingFunction(name: .easeOut))
            fillLayer.frame = targetRect
            CATransaction.commit()
        } else {
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            fillLayer.frame = targetRect
            CATransaction.commit()
        }
    }
}

final class StageRowView: NSView {
    private let dot = NSView()
    private let checkLabel = NSTextField(labelWithString: "✓")
    private let nameLabel: NSTextField
    let detailLabel: NSTextField

    init(title: String, initialDetail: String) {
        self.nameLabel = NSTextField(labelWithString: title)
        self.detailLabel = NSTextField(labelWithString: initialDetail)
        super.init(frame: .zero)

        dot.wantsLayer = true
        dot.layer?.cornerRadius = 3.5
        dot.translatesAutoresizingMaskIntoConstraints = false

        checkLabel.font = .systemFont(ofSize: 11, weight: .bold)
        checkLabel.textColor = NSColor(calibratedRed: 0.30, green: 0.85, blue: 0.56, alpha: 1.0)
        checkLabel.isHidden = true
        checkLabel.translatesAutoresizingMaskIntoConstraints = false

        let indicatorBox = NSView()
        indicatorBox.translatesAutoresizingMaskIntoConstraints = false
        indicatorBox.addSubview(dot)
        indicatorBox.addSubview(checkLabel)

        nameLabel.font = .systemFont(ofSize: 13, weight: .medium)
        nameLabel.translatesAutoresizingMaskIntoConstraints = false

        detailLabel.font = .monospacedDigitSystemFont(ofSize: 12.5, weight: .regular)
        detailLabel.lineBreakMode = .byTruncatingTail
        detailLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        detailLabel.translatesAutoresizingMaskIntoConstraints = false

        addSubview(indicatorBox)
        addSubview(nameLabel)
        addSubview(detailLabel)

        NSLayoutConstraint.activate([
            indicatorBox.leadingAnchor.constraint(equalTo: leadingAnchor),
            indicatorBox.centerYAnchor.constraint(equalTo: centerYAnchor),
            indicatorBox.widthAnchor.constraint(equalToConstant: 16),
            indicatorBox.heightAnchor.constraint(equalToConstant: 16),

            dot.centerXAnchor.constraint(equalTo: indicatorBox.centerXAnchor),
            dot.centerYAnchor.constraint(equalTo: indicatorBox.centerYAnchor),
            dot.widthAnchor.constraint(equalToConstant: 7),
            dot.heightAnchor.constraint(equalToConstant: 7),

            checkLabel.centerXAnchor.constraint(equalTo: indicatorBox.centerXAnchor),
            checkLabel.centerYAnchor.constraint(equalTo: indicatorBox.centerYAnchor),

            nameLabel.leadingAnchor.constraint(equalTo: indicatorBox.trailingAnchor, constant: 8),
            nameLabel.centerYAnchor.constraint(equalTo: centerYAnchor),
            nameLabel.widthAnchor.constraint(equalToConstant: 114),

            detailLabel.leadingAnchor.constraint(equalTo: nameLabel.trailingAnchor, constant: 10),
            detailLabel.trailingAnchor.constraint(equalTo: trailingAnchor),
            detailLabel.centerYAnchor.constraint(equalTo: centerYAnchor),
            heightAnchor.constraint(equalToConstant: 22),
        ])
        setState(.waiting)
    }

    required init?(coder: NSCoder) { fatalError() }

    func setState(_ state: StageState) {
        switch state {
        case .waiting:
            dot.isHidden = false
            checkLabel.isHidden = true
            dot.layer?.backgroundColor = NSColor(white: 1.0, alpha: 0.18).cgColor
            nameLabel.textColor = NSColor(white: 0.55, alpha: 1.0)
            detailLabel.textColor = NSColor(white: 0.42, alpha: 1.0)
        case .active:
            dot.isHidden = false
            checkLabel.isHidden = true
            dot.layer?.backgroundColor = NSColor(calibratedRed: 0.96, green: 0.45, blue: 0.71, alpha: 1.0).cgColor
            nameLabel.textColor = NSColor(white: 0.96, alpha: 1.0)
            detailLabel.textColor = NSColor(white: 0.80, alpha: 1.0)
        case .done:
            dot.isHidden = true
            checkLabel.isHidden = false
            nameLabel.textColor = NSColor(white: 0.86, alpha: 1.0)
            detailLabel.textColor = NSColor(white: 0.64, alpha: 1.0)
        case .failed:
            dot.isHidden = false
            checkLabel.isHidden = true
            dot.layer?.backgroundColor = NSColor(calibratedRed: 0.95, green: 0.35, blue: 0.35, alpha: 1.0).cgColor
            nameLabel.textColor = NSColor(white: 0.95, alpha: 1.0)
            detailLabel.textColor = NSColor(calibratedRed: 0.98, green: 0.55, blue: 0.55, alpha: 1.0)
        }
    }
}

final class GameSplashWindow: NSObject, NSWindowDelegate {
    let window: NSWindow
    private let logPath: String
    private var logHandle: FileHandle?
    private var pending = Data()
    private var pipelineCoverageDetail: String?
    private var finished = false
    private var timer: Timer?
    private let startedAt = Date()

    private let iconView = NSImageView()
    private let titleLabel = NSTextField(labelWithString: "mixVI")
    private let subtitleLabel = NSTextField(labelWithString: "Preparing shader & pipeline cache")
    private let percentLabel = NSTextField(labelWithString: "0%")
    private let cacheRow = StageRowView(title: "Shader cache", initialDetail: "Checking cache…")
    private let shadersRow = StageRowView(title: "Shader warmup", initialDetail: "Waiting to scan shader pack")
    private let libraryRow = StageRowView(title: "Metal library", initialDetail: "Waiting for shader scan")
    private let pipelinesRow = StageRowView(title: "Pipeline build", initialDetail: "Waiting for Metal")
    private let progressBar = SleekProgressBar()
    private let footerPhase = NSTextField(labelWithString: "Initializing…")
    private let footerElapsed = NSTextField(labelWithString: "00:00")

    init(logPath: String) {
        self.logPath = logPath
        let initialRect = GameSplashWindow.loadSavedFrame() ?? NSRect(x: 0, y: 0, width: 1280, height: 720)
        self.window = NSWindow(
            contentRect: initialRect,
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        super.init()

        window.delegate = self
        window.title = "mixVI"
        window.titleVisibility = .hidden
        window.titlebarAppearsTransparent = true
        window.isMovableByWindowBackground = true
        window.isReleasedWhenClosed = false
        window.appearance = NSAppearance(named: .darkAqua)
        window.backgroundColor = NSColor(calibratedRed: 0.04, green: 0.04, blue: 0.06, alpha: 1.0)
        if GameSplashWindow.loadSavedFrame() == nil {
            window.center()
        }

        let content = window.contentView!
        content.wantsLayer = true

        // Subtle atmospheric Vice-inspired ambient gradient backdrop
        let bgGlow = CAGradientLayer()
        bgGlow.colors = [
            NSColor(calibratedRed: 0.14, green: 0.07, blue: 0.18, alpha: 0.45).cgColor,
            NSColor(calibratedRed: 0.04, green: 0.04, blue: 0.07, alpha: 1.0).cgColor,
            NSColor(calibratedRed: 0.05, green: 0.10, blue: 0.16, alpha: 0.45).cgColor,
        ]
        bgGlow.startPoint = CGPoint(x: 0.1, y: 0.9)
        bgGlow.endPoint = CGPoint(x: 0.9, y: 0.1)
        bgGlow.frame = content.bounds
        bgGlow.autoresizingMask = [.layerWidthSizable, .layerHeightSizable]
        content.layer?.addSublayer(bgGlow)

        // Frosted glass card
        let card = NSVisualEffectView()
        card.material = .hudWindow
        card.blendingMode = .withinWindow
        card.state = .active
        card.wantsLayer = true
        card.layer?.cornerRadius = 18
        card.layer?.masksToBounds = true
        card.layer?.borderWidth = 1
        card.layer?.borderColor = NSColor(white: 1.0, alpha: 0.10).cgColor
        card.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(card)

        // Header: icon + title/subtitle + percent readout
        if let appIcon = NSApp.applicationIconImage {
            iconView.image = appIcon
        }
        iconView.imageScaling = .scaleProportionallyUpOrDown
        iconView.wantsLayer = true
        iconView.layer?.cornerRadius = 10
        iconView.layer?.masksToBounds = true
        iconView.translatesAutoresizingMaskIntoConstraints = false

        titleLabel.font = .systemFont(ofSize: 24, weight: .bold)
        titleLabel.textColor = .white
        subtitleLabel.font = .systemFont(ofSize: 13, weight: .regular)
        subtitleLabel.textColor = NSColor(white: 0.65, alpha: 1.0)

        let titleStack = NSStackView(views: [titleLabel, subtitleLabel])
        titleStack.orientation = .vertical
        titleStack.alignment = .leading
        titleStack.spacing = 2

        percentLabel.font = .monospacedDigitSystemFont(ofSize: 22, weight: .semibold)
        percentLabel.textColor = NSColor(white: 0.92, alpha: 1.0)
        percentLabel.alignment = .right

        let headerRow = NSStackView(views: [iconView, titleStack, NSView(), percentLabel])
        headerRow.orientation = .horizontal
        headerRow.alignment = .centerY
        headerRow.spacing = 14

        let divider = NSView()
        divider.wantsLayer = true
        divider.layer?.backgroundColor = NSColor(white: 1.0, alpha: 0.08).cgColor
        divider.translatesAutoresizingMaskIntoConstraints = false

        footerPhase.font = .systemFont(ofSize: 11.5, weight: .medium)
        footerPhase.textColor = NSColor(white: 0.55, alpha: 1.0)
        footerElapsed.font = .monospacedDigitSystemFont(ofSize: 11.5, weight: .regular)
        footerElapsed.textColor = NSColor(white: 0.48, alpha: 1.0)
        let footerRow = NSStackView(views: [footerPhase, NSView(), footerElapsed])
        footerRow.orientation = .horizontal
        footerRow.alignment = .centerY

        let mainStack = NSStackView()
        mainStack.orientation = .vertical
        mainStack.alignment = .leading
        mainStack.spacing = 10
        mainStack.translatesAutoresizingMaskIntoConstraints = false
        card.addSubview(mainStack)

        mainStack.addArrangedSubview(headerRow)
        mainStack.setCustomSpacing(16, after: headerRow)
        mainStack.addArrangedSubview(divider)
        mainStack.setCustomSpacing(16, after: divider)
        mainStack.addArrangedSubview(cacheRow)
        mainStack.addArrangedSubview(shadersRow)
        mainStack.addArrangedSubview(libraryRow)
        mainStack.addArrangedSubview(pipelinesRow)
        mainStack.setCustomSpacing(18, after: pipelinesRow)
        mainStack.addArrangedSubview(progressBar)
        mainStack.setCustomSpacing(8, after: progressBar)
        mainStack.addArrangedSubview(footerRow)

        NSLayoutConstraint.activate([
            card.centerXAnchor.constraint(equalTo: content.centerXAnchor),
            card.centerYAnchor.constraint(equalTo: content.centerYAnchor),
            card.widthAnchor.constraint(equalToConstant: 540),

            iconView.widthAnchor.constraint(equalToConstant: 44),
            iconView.heightAnchor.constraint(equalToConstant: 44),

            mainStack.leadingAnchor.constraint(equalTo: card.leadingAnchor, constant: 28),
            mainStack.trailingAnchor.constraint(equalTo: card.trailingAnchor, constant: -28),
            mainStack.topAnchor.constraint(equalTo: card.topAnchor, constant: 26),
            mainStack.bottomAnchor.constraint(equalTo: card.bottomAnchor, constant: -24),

            headerRow.widthAnchor.constraint(equalTo: mainStack.widthAnchor),
            divider.widthAnchor.constraint(equalTo: mainStack.widthAnchor),
            divider.heightAnchor.constraint(equalToConstant: 1),
            cacheRow.widthAnchor.constraint(equalTo: mainStack.widthAnchor),
            shadersRow.widthAnchor.constraint(equalTo: mainStack.widthAnchor),
            libraryRow.widthAnchor.constraint(equalTo: mainStack.widthAnchor),
            pipelinesRow.widthAnchor.constraint(equalTo: mainStack.widthAnchor),
            progressBar.widthAnchor.constraint(equalTo: mainStack.widthAnchor),
            footerRow.widthAnchor.constraint(equalTo: mainStack.widthAnchor),
        ])

        cacheRow.setState(.active)
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        timer = Timer.scheduledTimer(timeInterval: 0.2, target: self, selector: #selector(pollLog), userInfo: nil, repeats: true)
    }

    private static func framePath() -> String {
        let home = NSHomeDirectory()
        return (home as NSString).appendingPathComponent("Library/Caches/mixVI/window-frame.txt")
    }

    private static func loadSavedFrame() -> NSRect? {
        guard let text = try? String(contentsOfFile: framePath(), encoding: .utf8) else { return nil }
        let parts = text.trimmingCharacters(in: .whitespacesAndNewlines).split(separator: " ")
        guard parts.count == 4,
              let x = Double(parts[0]), let y = Double(parts[1]),
              let w = Double(parts[2]), let h = Double(parts[3]),
              w >= 320, h >= 200, w <= 16384, h <= 16384 else { return nil }
        let target = NSRect(x: x, y: y, width: w, height: h)
        let visible = NSScreen.screens.contains { !$0.visibleFrame.intersection(target).isEmpty }
        return visible ? target : nil
    }

    func saveFrame() {
        let f = window.frame
        guard f.size.width >= 320, f.size.height >= 200 else { return }
        let path = GameSplashWindow.framePath()
        let dir = (path as NSString).deletingLastPathComponent
        try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
        let line = String(format: "%.1f %.1f %.1f %.1f\n", f.origin.x, f.origin.y, f.size.width, f.size.height)
        try? line.write(toFile: path, atomically: true, encoding: .utf8)
    }

    func showPreparationStatus(_ message: String) {
        footerPhase.stringValue = message
    }

    func markLaunchingGame() {
        finished = true
        pollLog()
        timer?.invalidate()
        timer = nil
        cacheRow.setState(.done)
        shadersRow.setState(.done)
        libraryRow.setState(.done)
        pipelinesRow.setState(.done)
        subtitleLabel.stringValue = "Starting game…"
        pipelinesRow.detailLabel.stringValue = pipelineCoverageDetail ?? "Cache ready — booting title"
        footerPhase.stringValue = "Launching Wine & Metal bridge…"
        percentLabel.stringValue = "100%"
        progressBar.setProgress(100)
        saveFrame()
    }

    func markFailed(_ message: String) {
        finished = true
        pollLog()
        timer?.invalidate()
        timer = nil
        subtitleLabel.stringValue = "Prewarm interrupted"
        pipelinesRow.setState(.failed)
        pipelinesRow.detailLabel.stringValue = message
        footerPhase.stringValue = "Failed"
    }

    private func phaseProgress(_ line: String, kind: String) -> (String, Double)? {
        guard let suffix = line.range(of: " \(kind) ("),
              let start = line[..<suffix.lowerBound].range(of: ": ", options: .backwards) else { return nil }
        let label = String(line[start.upperBound..<suffix.lowerBound])
        let numbers = label.split(separator: " ")
        guard numbers.count == 3, let done = Double(numbers[0]), let total = Double(numbers[2]), total > 0 else {
            return nil
        }
        return (label, done * 100 / total)
    }

    private func consume(_ line: String) {
        if line == "mixVI prewarm reused" {
            cacheRow.detailLabel.stringValue = "Matching shader cache found"
            shadersRow.detailLabel.stringValue = "Prepared shaders reused"
            libraryRow.detailLabel.stringValue = "Prepared archives available"
            pipelinesRow.detailLabel.stringValue = "Prepared pipelines reused"
            cacheRow.setState(.done)
            shadersRow.setState(.done)
            libraryRow.setState(.done)
            pipelinesRow.setState(.done)
            footerPhase.stringValue = "Prepared cache ready"
            percentLabel.stringValue = "100%"
            progressBar.setProgress(100)
        } else if line.hasPrefix("mixVI shader coverage ") || line.hasPrefix("mixVI prewarm coverage ") {
            let fields = line.split(separator: " ")
            if fields.count == 5, let resolved = Int(fields[3]), let total = Int(fields[4]),
               resolved >= 0, total > 0, resolved <= total {
                if fields[1] == "shader" {
                    shadersRow.detailLabel.stringValue = "\(resolved) / \(total) available, \(total - resolved) refused"
                    shadersRow.setState(.done)
                } else {
                    let detail = "\(resolved) / \(total) resolved, \(total - resolved) unresolved"
                    pipelineCoverageDetail = detail
                    pipelinesRow.detailLabel.stringValue = detail
                    pipelinesRow.setState(.done)
                }
            }
        } else if let statistics = line.range(of: "; all files so far: ") {
            cacheRow.detailLabel.stringValue = String(line[statistics.upperBound...])
            cacheRow.setState(.done)
            if let (count, percent) = phaseProgress(line, kind: "containers") {
                shadersRow.setState(.active)
                shadersRow.detailLabel.stringValue = "\(count) containers checked"
                footerPhase.stringValue = "Translating shaders…"
                percentLabel.stringValue = "\(Int(percent))%"
                progressBar.setProgress(percent)
            }
        } else if line.hasPrefix("containers   ") {
            if let statistics = line.range(of: ": ") {
                cacheRow.detailLabel.stringValue = String(line[statistics.upperBound...])
            }
            cacheRow.setState(.done)
            shadersRow.detailLabel.stringValue = "Shader scan complete"
            shadersRow.setState(.done)
            libraryRow.setState(.active)
            if libraryRow.detailLabel.stringValue.hasPrefix("Waiting") {
                libraryRow.detailLabel.stringValue = "Loading Metal libraries and archive shards"
            }
            footerPhase.stringValue = "Loading Metal libraries…"
            percentLabel.stringValue = "0%"
            progressBar.setProgress(0)
        } else if let end = line.range(of: " binary archive shards opened"),
                  line.hasPrefix("mix_metal: ") {
            let count = line.dropFirst("mix_metal: ".count).prefix(upTo: end.lowerBound)
            libraryRow.detailLabel.stringValue = "\(count) archive shards open"
            libraryRow.setState(.active)
        } else if let (count, percent) = phaseProgress(line, kind: "pipelines to make") {
            if libraryRow.detailLabel.stringValue.hasPrefix("Loading") || libraryRow.detailLabel.stringValue.contains("archive shards") {
                libraryRow.detailLabel.stringValue = "Metal libraries available"
                libraryRow.setState(.done)
            }
            pipelinesRow.setState(.active)
            pipelinesRow.detailLabel.stringValue = "\(count) pipelines checked"
            footerPhase.stringValue = "Building Metal pipelines…"
            percentLabel.stringValue = "\(Int(percent))%"
            progressBar.setProgress(percent)
        }
    }

    @objc private func pollLog() {
        let elapsed = Int(Date().timeIntervalSince(startedAt))
        footerElapsed.stringValue = String(format: "%02d:%02d", elapsed / 60, elapsed % 60)

        if logHandle == nil {
            logHandle = FileHandle(forReadingAtPath: logPath)
        }
        guard let handle = logHandle else { return }
        let chunk = handle.availableData
        if !chunk.isEmpty {
            pending.append(chunk)
            while let newline = pending.firstIndex(of: 0x0a) {
                let lineData = pending[..<newline]
                pending.removeSubrange(...newline)
                if let line = String(data: lineData, encoding: .utf8) {
                    consume(line.trimmingCharacters(in: .whitespacesAndNewlines))
                }
            }
        }
        if finished && !pending.isEmpty {
            if let line = String(data: pending, encoding: .utf8) {
                consume(line.trimmingCharacters(in: .whitespacesAndNewlines))
            }
            pending.removeAll()
        }
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        NSApp.terminate(nil)
        return false
    }
}

final class MixVIAppDelegate: NSObject, NSApplicationDelegate {
    private var statusItem: NSStatusItem?
    private var statusMenuItem: NSMenuItem?
    private var wineProcess: Process?
    private var prewarmProcess: Process?
    private var splash: GameSplashWindow?
    private var logDir: String = ""
    private var extraEnv: [String: String] = [:]
    private var terminateSignal: DispatchSourceSignal?
    private var reportedExit = false

    func applicationDidFinishLaunching(_ notification: Notification) {
        let env = ProcessInfo.processInfo.environment
        self.logDir = env["MIXVI_LOG_DIR"] ?? ""
        logLauncher("AppKit started")
        // The game-mode wrapper ends bounded runs with SIGTERM. Let AppKit
        // stop its Wine child before the launcher exits. A caught rather
        // than ignored signal keeps the child's default disposition on exec.
        signal(SIGTERM) { _ in }
        let source = DispatchSource.makeSignalSource(signal: SIGTERM, queue: .main)
        source.setEventHandler { [weak self] in self?.quitApp() }
        source.resume()
        terminateSignal = source
        setupMainMenu()
        setupStatusItem()

        DistributedNotificationCenter.default().addObserver(
            self,
            selector: #selector(handleGameWindowReady),
            name: NSNotification.Name("org.mixvi.game.windowReady"),
            object: nil
        )

        if env["MIXVI_PREWARM_ACTIVE"] == "1",
           let script = env["MIXVI_PREWARM_SCRIPT"],
           let wine = env["MIXVI_WINE"],
           let exe = env["MIXVI_EXE"],
           let title = env["MIXVI_PREWARM_TITLE"] {
            runPrewarm(script: script, wine: wine, exe: exe, title: title)
        } else {
            launchWine()
        }
    }

    private func setupMainMenu() {
        let mainMenu = NSMenu()
        let appMenuItem = NSMenuItem()
        mainMenu.addItem(appMenuItem)
        let appMenu = NSMenu(title: "mixVI")
        appMenu.addItem(withTitle: "Open Logs Folder", action: #selector(openLogs), keyEquivalent: "l")
        appMenu.addItem(.separator())
        appMenu.addItem(withTitle: "Quit mixVI", action: #selector(quitApp), keyEquivalent: "q")
        appMenuItem.submenu = appMenu
        NSApp.mainMenu = mainMenu
    }

    private func setupStatusItem() {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        item.button?.title = "mixVI"
        let menu = NSMenu()
        let header = NSMenuItem(title: "Status: Starting…", action: nil, keyEquivalent: "")
        header.isEnabled = false
        menu.addItem(header)
        self.statusMenuItem = header
        menu.addItem(.separator())
        if !logDir.isEmpty {
            menu.addItem(withTitle: "Open Logs Folder", action: #selector(openLogs), keyEquivalent: "")
        }
        menu.addItem(withTitle: "Quit mixVI", action: #selector(quitApp), keyEquivalent: "")
        item.menu = menu
        self.statusItem = item
    }

    private func logLauncher(_ message: String) {
        let line = "mixVI launcher: \(message)\n"
        let path = (logDir as NSString).appendingPathComponent("launcher.log")
        guard !logDir.isEmpty, let handle = FileHandle(forWritingAtPath: path) else {
            fputs(line, stderr)
            return
        }
        handle.seekToEndOfFile()
        handle.write(Data(line.utf8))
        try? handle.close()
    }

    private func recordExit(_ status: Int32, _ message: String) {
        guard !reportedExit else { return }
        reportedExit = true
        logLauncher(message)
        guard !logDir.isEmpty else { return }
        let path = (logDir as NSString).appendingPathComponent("exit-status")
        do {
            try "\(status)\n".write(toFile: path, atomically: true, encoding: .utf8)
        } catch {
            logLauncher("could not write exit status: \(error.localizedDescription)")
        }
    }

    private func shellStatus(_ child: Process) -> Int32 {
        child.terminationReason == .uncaughtSignal ? 128 + child.terminationStatus : child.terminationStatus
    }

    private func runPrewarm(script: String, wine: String, exe: String, title: String) {
        statusMenuItem?.title = "Status: Preparing shaders…"
        logLauncher("starting prewarm")
        let logFile = (NSTemporaryDirectory() as NSString).appendingPathComponent("mixvi-prewarm-\(getpid()).log")
        FileManager.default.createFile(atPath: logFile, contents: nil)
        if ProcessInfo.processInfo.environment["MIX_HEADLESS"] != "1" {
            self.splash = GameSplashWindow(logPath: logFile)
        }

        // A checkout can live in a protected folder. Let the visible app
        // request read access before its shell needs to open the script.
        let waiting = DispatchWorkItem { [weak self] in
            self?.logLauncher("still waiting to open the preparation script")
            self?.splash?.showPreparationStatus("Waiting for file access. Check for a macOS prompt.")
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 3, execute: waiting)
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let check = Result { try FileHandle(forReadingFrom: URL(fileURLWithPath: script)).close() }
            DispatchQueue.main.async { [weak self] in
                waiting.cancel()
                guard let self, !self.reportedExit else { return }
                switch check {
                case .success:
                    self.logLauncher("preparation script is readable")
                    self.splash?.showPreparationStatus("Checking the prepared cache…")
                    self.launchPrewarm(script: script, wine: wine, exe: exe, title: title, logFile: logFile)
                case .failure(let error):
                    self.recordExit(1, "cannot read preparation script: \(error.localizedDescription)")
                    self.splash?.markFailed("Cannot read preparation script")
                    DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { NSApp.terminate(nil) }
                }
            }
        }
    }

    private func launchPrewarm(script: String, wine: String, exe: String, title: String, logFile: String) {
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/bin/sh")
        proc.arguments = [script, wine, exe, title]
        var childEnv = ProcessInfo.processInfo.environment
        childEnv["MIX_PREWARM_WINDOW"] = "0"
        childEnv["MIX_PREWARM_LOG_FILE"] = logFile
        proc.environment = childEnv

        let outPipe = Pipe()
        proc.standardOutput = outPipe
        if !logDir.isEmpty,
           let childError = FileHandle(forWritingAtPath: (logDir as NSString).appendingPathComponent("game.log")) {
            childError.seekToEndOfFile()
            proc.standardError = childError
        } else {
            proc.standardError = FileHandle.standardError
        }
        self.prewarmProcess = proc

        proc.terminationHandler = { [weak self] p in
            let outData = outPipe.fileHandleForReading.readDataToEndOfFile()
            let outStr = String(data: outData, encoding: .utf8)?
                .trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            DispatchQueue.main.async {
                guard let self else { return }
                self.prewarmProcess = nil
                let status = self.shellStatus(p)
                if status == 0 {
                    self.logLauncher("prewarm passed")
                    if !outStr.isEmpty && outStr.hasPrefix("/") {
                        self.extraEnv["MIX_METAL_CACHE"] = outStr
                        self.extraEnv["MIX_SHADER_CACHE_DIR"] = "Z:\(outStr)/shaders"
                    }
                    self.splash?.markLaunchingGame()
                    self.launchWine()
                } else {
                    self.recordExit(status, "prewarm exited with status \(status)")
                    self.splash?.markFailed("Prewarm exited with status \(status)")
                    DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
                        NSApp.terminate(nil)
                    }
                }
            }
        }

        do {
            try proc.run()
        } catch {
            recordExit(1, "failed to launch prewarm: \(error.localizedDescription)")
            splash?.markFailed(error.localizedDescription)
            NSApp.terminate(nil)
        }
    }

    private func launchWine() {
        let env = ProcessInfo.processInfo.environment
        guard let winePath = env["MIXVI_WINE"], !winePath.isEmpty else {
            recordExit(1, "MIXVI_WINE is missing")
            NSApp.terminate(nil)
            return
        }

        logLauncher("starting Wine")
        let wineArgs = Array(CommandLine.arguments.dropFirst())
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: winePath)
        proc.arguments = wineArgs

        var childEnv = env
        for (k, v) in extraEnv {
            childEnv[k] = v
        }
        proc.environment = childEnv

        if !logDir.isEmpty {
            let stdoutPath = (logDir as NSString).appendingPathComponent("stdout.log")
            let stderrPath = (logDir as NSString).appendingPathComponent("game.log")
            if let out = FileHandle(forWritingAtPath: stdoutPath) {
                out.seekToEndOfFile()
                proc.standardOutput = out
            }
            if let err = FileHandle(forWritingAtPath: stderrPath) {
                err.seekToEndOfFile()
                proc.standardError = err
            }
        }

        proc.terminationHandler = { [weak self] p in
            DispatchQueue.main.async {
                guard let self else { return }
                let status = self.shellStatus(p)
                self.recordExit(status, "Wine exited with status \(status)")
                exit(status)
            }
        }

        do {
            try proc.run()
            self.wineProcess = proc
            statusMenuItem?.title = "Status: Running"
            logLauncher("Wine started")
            if env["MIX_HEADLESS"] == "1" {
                handleGameWindowReady()
            } else if splash == nil {
                NSApp.setActivationPolicy(.accessory)
            }
        } catch {
            recordExit(1, "failed to launch Wine: \(error.localizedDescription)")
            NSApp.terminate(nil)
        }
    }

    @objc private func handleGameWindowReady() {
        splash?.window.orderOut(nil)
        splash = nil
        if ProcessInfo.processInfo.environment["MIX_HEADLESS"] != "1" {
            NSApp.setActivationPolicy(.accessory)
        }
    }

    @objc private func openLogs() {
        guard !logDir.isEmpty else { return }
        NSWorkspace.shared.open(URL(fileURLWithPath: logDir))
    }

    @objc private func quitApp() {
        if let pre = prewarmProcess, pre.isRunning {
            pre.terminate()
        }
        if let wine = wineProcess, wine.isRunning {
            wine.terminate()
        }
        NSApp.terminate(nil)
    }

    func applicationWillTerminate(_ notification: Notification) {
        recordExit(130, "app was closed")
        if let pre = prewarmProcess, pre.isRunning {
            pre.terminate()
        }
        if let wine = wineProcess, wine.isRunning {
            wine.terminate()
        }
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let delegate = MixVIAppDelegate()
app.delegate = delegate
app.run()
