import Foundation
import IOKit
import IOUSBHost

// MARK: - Original Xbox One controller over USB

/// The original wired Xbox One controller (model 1537) is not a HID device, so
/// GameController never lists it. The launcher reads it here through IOUSBHost
/// with Microsoft's GIP protocol (packet layout as in Linux's xpad driver).
/// Only while the Controls page is open and the game is not running, because
/// the game's Wine (MIX_XBOX_USB) needs the interface for itself.
enum XboxOneUSB {
    static let vendor = 0x045e
    static let products = [0x02d1, 0x02dd]  // 1537, and the same pad with 2015 firmware

    /// Whether the controller is plugged in. Reads the USB registry only, so
    /// it never takes the controller from the game. Checks both configured
    /// `IOUSBHostInterface`s and unconfigured `IOUSBHostDevice`s (macOS often
    /// leaves model 1537 unconfigured until a driver claims it).
    static var isConnected: Bool {
        if let s = firstInterface() { IOObjectRelease(s); return true }
        if let s = firstDevice() { IOObjectRelease(s); return true }
        return false
    }

    fileprivate static func firstInterface() -> io_service_t? {
        for product in products {
            let match = IOServiceMatching("IOUSBHostInterface") as NSMutableDictionary
            match["IOPropertyMatch"] = ["idVendor": vendor, "idProduct": product, "bInterfaceNumber": 0]
            let service = IOServiceGetMatchingService(kIOMainPortDefault, match)
            if service != IO_OBJECT_NULL { return service }
        }
        return nil
    }

    fileprivate static func firstDevice() -> io_service_t? {
        for product in products {
            let match = IOServiceMatching("IOUSBHostDevice") as NSMutableDictionary
            match["IOPropertyMatch"] = ["idVendor": vendor, "idProduct": product]
            let service = IOServiceGetMatchingService(kIOMainPortDefault, match)
            if service != IO_OBJECT_NULL { return service }
        }
        return nil
    }

    struct State: Equatable {
        var lsX: Float = 0, lsY: Float = 0, rsX: Float = 0, rsY: Float = 0
        var lt: Float = 0, rt: Float = 0
        var pressed: Set<String> = []
    }

    /// Updates `state` from one GIP packet: 0x20 is the input report, 0x07 the Guide button.
    static func parse(_ d: [UInt8], into state: inout State) {
        func s16(_ i: Int) -> Float { Float(Int16(bitPattern: UInt16(d[i]) | UInt16(d[i + 1]) << 8)) / 32767 }
        func u10(_ i: Int) -> Float { Float((UInt16(d[i]) | UInt16(d[i + 1]) << 8) & 0x3ff) / 1023 }
        if d.count >= 18 && d[0] == 0x20 {
            var down = state.pressed.intersection(["guide"])
            let bits: [(Int, UInt8, String)] = [
                (4, 0x10, "face_a"), (4, 0x20, "face_b"), (4, 0x40, "face_x"), (4, 0x80, "face_y"),
                (4, 0x04, "menu"), (4, 0x08, "view"), (5, 0x10, "lb"), (5, 0x20, "rb"),
                (5, 0x40, "ls"), (5, 0x80, "rs"),
            ]
            for (byte, mask, name) in bits where d[byte] & mask != 0 { down.insert(name) }
            if d[5] & 0x0f != 0 { down.insert("dpad") }
            state.lt = u10(6); state.rt = u10(8)
            state.lsX = max(-1, s16(10)); state.lsY = max(-1, s16(12))
            state.rsX = max(-1, s16(14)); state.rsY = max(-1, s16(16))
            if state.lt > 0.08 { down.insert("lt") }
            if state.rt > 0.08 { down.insert("rt") }
            state.pressed = down
        } else if d.count >= 5 && d[0] == 0x07 {
            if d[4] & 1 != 0 { state.pressed.insert("guide") } else { state.pressed.remove("guide") }
        }
    }

    /// Opens the controller on a background thread, switches it on and keeps
    /// `state` current until `stop()`, which hands the interface back.
    final class Reader {
        private let lock = NSLock()
        private var _state: State?
        private var running = false
        private var thread: Thread?
        private var activeInPipe: IOUSBHostPipe?

        /// The latest state, or nil while no controller is open.
        var state: State? { lock.withLock { _state } }

        func start() {
            lock.withLock {
                guard thread == nil else { return }
                running = true
                let t = Thread { [weak self] in self?.loop() }
                t.name = "Xbox One USB"
                thread = t
                t.start()
            }
        }

        func stop() {
            let pipe: IOUSBHostPipe? = lock.withLock {
                running = false
                return activeInPipe
            }
            // Interrupt pipes require completionTimeout == 0, so abort the pending IN request on stop.
            _ = try? pipe?.__abort(with: .synchronous)
        }

        private var isRunning: Bool { lock.withLock { running } }

        private func loop() {
            defer { lock.withLock { _state = nil; thread = nil } }
            while isRunning {
                if let (iface, dev) = open() {
                    read(iface)
                    iface.destroy()
                    dev?.destroy()
                    lock.withLock { _state = nil }
                }
                // Plugged out, or not plugged in yet: look again shortly.
                Thread.sleep(forTimeInterval: 0.5)
            }
        }

        private func open() -> (IOUSBHostInterface, IOUSBHostDevice?)? {
            if let service = XboxOneUSB.firstInterface() {
                defer { IOObjectRelease(service) }
                if let iface = try? IOUSBHostInterface(__ioService: service, options: [], queue: nil, interestHandler: nil) {
                    return (iface, nil)
                }
            }
            guard let devService = XboxOneUSB.firstDevice() else { return nil }
            let dev: IOUSBHostDevice?
            do {
                dev = try IOUSBHostDevice(__ioService: devService, options: [], queue: nil, interestHandler: nil)
                IOObjectRelease(devService)
            } catch {
                IOObjectRelease(devService)
                return nil
            }
            guard let hostDev = dev else { return nil }
            _ = try? hostDev.__configure(withValue: 1, matchInterfaces: true)
            for _ in 0..<10 {
                if let ifService = XboxOneUSB.firstInterface() {
                    let iface = try? IOUSBHostInterface(__ioService: ifService, options: [], queue: nil, interestHandler: nil)
                    IOObjectRelease(ifService)
                    if let iface { return (iface, hostDev) }
                }
                Thread.sleep(forTimeInterval: 0.02)
            }
            hostDev.destroy()
            return nil
        }

        private static func makeIOData(_ iface: IOUSBHostInterface, bytes: [UInt8]) -> NSMutableData? {
            guard let data = try? iface.ioData(withCapacity: bytes.count) else { return nil }
            bytes.withUnsafeBytes { raw in
                if let src = raw.baseAddress {
                    memcpy(data.mutableBytes, src, bytes.count)
                }
            }
            return data
        }

        private func read(_ iface: IOUSBHostInterface) {
            // Original model 1537 uses interrupt OUT 0x01 (or 0x02) and IN 0x81 (or 0x82).
            guard let out = ([0x01, 0x02] as [Int]).lazy.compactMap({ try? iface.copyPipe(withAddress: $0) }).first,
                  let inp = ([0x81, 0x82] as [Int]).lazy.compactMap({ try? iface.copyPipe(withAddress: $0) }).first,
                  let powerOn = Self.makeIOData(iface, bytes: [0x05, 0x20, 0x00, 0x01, 0x00]),
                  let buf = try? iface.ioData(withCapacity: 64) else { return }

            lock.withLock { activeInPipe = inp }
            defer { lock.withLock { activeInPipe = nil } }

            var sent = 0
            guard (try? out.__sendIORequest(with: powerOn, bytesTransferred: &sent, completionTimeout: 0)) != nil else {
                return
            }
            lock.withLock { _state = State() }
            while isRunning {
                var n = 0
                do {
                    try inp.__sendIORequest(with: buf, bytesTransferred: &n, completionTimeout: 0)
                } catch {
                    return  // aborted by stop(), unplugged, or taken by another program
                }
                guard n > 0 else { continue }
                let d = [UInt8](UnsafeBufferPointer(start: buf.bytes.assumingMemoryBound(to: UInt8.self), count: n))
                // A Guide packet asking for an ACK (flag 0x10) is resent until it gets one.
                if d.count >= 4 && d[0] == 0x07 && d[1] & 0x10 != 0,
                   let ack = Self.makeIOData(iface, bytes: [0x01, 0x20, d[2], 0x09, 0x00, 0x07, 0x20, 0x02, 0, 0, 0, 0, 0]) {
                    _ = try? out.__sendIORequest(with: ack, bytesTransferred: &sent, completionTimeout: 0)
                }
                lock.withLock {
                    var s = _state ?? State()
                    XboxOneUSB.parse(d, into: &s)
                    _state = s
                }
            }
        }
    }
}
