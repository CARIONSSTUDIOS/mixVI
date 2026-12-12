import AppKit
import Darwin

final class PrewarmWindow: NSObject {
    private let window = NSWindow(
        contentRect: NSRect(x: 0, y: 0, width: 520, height: 252),
        styleMask: [.titled, .miniaturizable], backing: .buffered, defer: false
    )
    private let log: FileHandle
    private let launcher: pid_t
    private var pending = Data()
    private var stoppedAt: Date?
    private var pipelineCoverageDetail: String?
    private var unresolvedDetails: [String] = []

    private let title = NSTextField(labelWithString: "Preparing mixVI")
    private let cache = NSTextField(labelWithString: "Checking the cache for this build")
    private let shaders = NSTextField(labelWithString: "Waiting to scan the shader pack")
    private let library = NSTextField(labelWithString: "Waiting for the shader scan")
    private let pipelines = NSTextField(labelWithString: "Waiting for Metal")
    private let unresolved = NSTextField(labelWithString: "")
    private let unresolvedRow = NSStackView()
    private let progress = NSProgressIndicator()

    init(log: FileHandle, launcher: pid_t) {
        self.log = log
        self.launcher = launcher
        super.init()

        window.title = "mixVI"
        window.isReleasedWhenClosed = false
        let content = window.contentView!
        let stack = NSStackView()
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 10
        stack.translatesAutoresizingMaskIntoConstraints = false
        content.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 24),
            stack.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -24),
            stack.topAnchor.constraint(equalTo: content.topAnchor, constant: 24),
        ])
        title.font = .systemFont(ofSize: 23, weight: .semibold)
        stack.addArrangedSubview(title)
        for (name, detail) in [
            ("Shader cache", cache), ("Shader warmup", shaders),
            ("Metal library", library), ("Pipeline build", pipelines), ("Unresolved", unresolved),
        ] {
            let label = NSTextField(labelWithString: name)
            label.font = .systemFont(ofSize: 13, weight: .semibold)
            label.widthAnchor.constraint(equalToConstant: 116).isActive = true
            detail.textColor = .secondaryLabelColor
            detail.lineBreakMode = .byTruncatingTail
            detail.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            let row = detail === unresolved ? unresolvedRow : NSStackView()
            row.addArrangedSubview(label)
            row.addArrangedSubview(detail)
            row.spacing = 8
            stack.addArrangedSubview(row)
            row.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        }
        unresolvedRow.isHidden = true
        progress.style = .bar
        progress.isIndeterminate = false
        progress.minValue = 0
        progress.maxValue = 100
        stack.addArrangedSubview(progress)
        progress.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        window.center()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate()
        _ = Timer.scheduledTimer(timeInterval: 0.2, target: self, selector: #selector(update), userInfo: nil, repeats: true)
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

    private func showUnresolved(_ detail: String) {
        unresolvedDetails.append(detail)
        unresolved.stringValue = unresolvedDetails.first ?? detail
        unresolved.toolTip = unresolvedDetails.joined(separator: "\n")
        unresolvedRow.isHidden = false
    }

    private func consume(_ line: String) {
        let unresolvedPrefix = "  unresolved shader-pack record "
        if line.hasPrefix(unresolvedPrefix) {
            showUnresolved(String(line.dropFirst(unresolvedPrefix.count)))
        } else if !unresolvedDetails.isEmpty, line.hasPrefix("  "),
                  line.contains(" more skipped records. ") {
            showUnresolved(String(line.dropFirst(2)))
        } else if line == "mixVI prewarm reused" {
            cache.stringValue = "Matching shader cache found"
            shaders.stringValue = "Prepared shaders reused"
            library.stringValue = "Prepared archives available"
            pipelines.stringValue = "Prepared pipelines reused"
        } else if line.hasPrefix("mixVI shader coverage ") || line.hasPrefix("mixVI prewarm coverage ") {
            let fields = line.split(separator: " ")
            if fields.count == 5, let resolved = Int(fields[3]), let total = Int(fields[4]),
               resolved >= 0, total > 0, resolved <= total {
                if fields[1] == "shader" {
                    shaders.stringValue = "\(resolved) / \(total) available, \(total - resolved) refused"
                } else {
                    let detail = "\(resolved) / \(total) resolved, \(total - resolved) unresolved"
                    pipelineCoverageDetail = detail
                    pipelines.stringValue = detail
                }
            }
        } else if line.hasPrefix("mixVI archive write failures "),
                  let count = Int(line.dropFirst("mixVI archive write failures ".count)), count > 0 {
            library.stringValue = "\(count) pipeline archive writes failed"
        } else if line == "mixVI prewarm retrying archives" {
            unresolvedDetails.removeAll()
            unresolved.stringValue = ""
            unresolved.toolTip = nil
            unresolvedRow.isHidden = true
            library.stringValue = "Retrying Metal archive validation"
            pipelines.stringValue = "Checking rebuilt pipelines"
            progress.doubleValue = 0
        } else if let statistics = line.range(of: "; all files so far: ") {
            cache.stringValue = String(line[statistics.upperBound...])
            if let (count, percent) = phaseProgress(line, kind: "containers") {
                shaders.stringValue = "\(count) containers checked (\(Int(percent))%)"
                progress.doubleValue = percent
            }
        } else if line.hasPrefix("containers   ") {
            if let statistics = line.range(of: ": ") {
                cache.stringValue = String(line[statistics.upperBound...])
            }
            shaders.stringValue = "Shader scan complete"
            if library.stringValue.hasPrefix("Waiting") {
                library.stringValue = "Loading Metal libraries and archive shards"
            }
            progress.doubleValue = 0
        } else if let end = line.range(of: " binary archive shards opened"),
                  line.hasPrefix("mix_metal: ") {
            let count = line.dropFirst("mix_metal: ".count).prefix(upTo: end.lowerBound)
            library.stringValue = "\(count) archive shards open. Others load on demand."
        } else if let (count, percent) = phaseProgress(line, kind: "pipelines to make") {
            if library.stringValue.hasPrefix("Loading") {
                library.stringValue = "Metal libraries available"
            }
            pipelines.stringValue = "\(count) pipelines checked (\(Int(percent))%)"
            progress.doubleValue = percent
        } else if line == "mixVI prewarm ready" {
            title.stringValue = "Ready to launch"
            pipelines.stringValue = pipelineCoverageDetail ?? "Pipeline cache ready"
            progress.doubleValue = 100
            stoppedAt = Date()
        } else if line.hasPrefix("mixVI prewarm failed: ") {
            title.stringValue = "Prewarm interrupted"
            pipelines.stringValue = String(line.dropFirst("mixVI prewarm failed: ".count))
            stoppedAt = Date()
        }
    }

    @objc private func update() {
        if let data = try? log.readToEnd(), !data.isEmpty {
            pending.append(data)
            var start = pending.startIndex
            while let newline = pending[start...].firstIndex(of: 10) {
                consume(String(decoding: pending[start..<newline], as: UTF8.self))
                start = pending.index(after: newline)
            }
            pending.removeSubrange(..<start)
        }
        if let end = stoppedAt {
            if Date().timeIntervalSince(end) >= 1.4 { NSApp.terminate(nil) }
        } else if kill(launcher, 0) != 0 {
            NSApp.terminate(nil)
        }
    }
}

let arguments = CommandLine.arguments
guard arguments.count == 3,
      let log = FileHandle(forReadingAtPath: arguments[1]),
      let launcher = pid_t(arguments[2]) else { exit(2) }
let app = NSApplication.shared
app.setActivationPolicy(.regular)
let controller = PrewarmWindow(log: log, launcher: launcher)
withExtendedLifetime(controller) { app.run() }
