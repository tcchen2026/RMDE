// SPDX-License-Identifier: Apache-2.0
import Foundation

public enum RDError: Error, CustomStringConvertible, Equatable {
    case protocolViolation(String), resourceLimit(String), disconnected(String)
    public var description: String {
        switch self { case .protocolViolation(let s), .resourceLimit(let s), .disconnected(let s): return s }
    }
}
public struct ByteReader {
    public let bytes: [UInt8]; public private(set) var offset = 0
    public init(_ data: Data) { bytes = Array(data) }
    public init(_ bytes: [UInt8]) { self.bytes = bytes }
    public var remaining: Int { bytes.count - offset }
    public mutating func u8() throws -> UInt8 {
        guard remaining >= 1 else { throw RDError.protocolViolation("Truncated integer") }
        defer { offset += 1 }; return bytes[offset]
    }
    public mutating func u16() throws -> UInt16 { let a = try u8(); return (UInt16(a) << 8) | UInt16(try u8()) }
    public mutating func u32() throws -> UInt32 { let a = try u16(); return (UInt32(a) << 16) | UInt32(try u16()) }
    public mutating func i32() throws -> Int { Int(Int32(bitPattern: try u32())) }
    public mutating func tail() -> [UInt8] { defer { offset = bytes.count }; return Array(bytes[offset...]) }
}
public enum Kind: UInt8 { case hello = 1, welcome, desktopTile, applied, command, reply, revoked, ping, pong, clipboard, error, scene, windowTile }
public struct Frame: Equatable {
    public let kind: Kind, sequence: UInt32, payload: Data
    public init(_ kind: Kind, sequence: UInt32 = 0, payload: Data = Data()) { self.kind = kind; self.sequence = sequence; self.payload = payload }
    public func encoded() throws -> Data {
        guard payload.count <= 131072 else { throw RDError.resourceLimit("RDH1 payload limit") }
        var out = Data([82,68,72,49,1,kind.rawValue,0,0]); out.appendBE(sequence); out.appendBE(UInt32(payload.count)); out.append(payload); return out
    }
    public static func json(_ kind: Kind, _ value: [String: Any], sequence: UInt32 = 0) throws -> Frame {
        Frame(kind, sequence: sequence, payload: try JSONSerialization.data(withJSONObject: value, options: [.sortedKeys]))
    }
    public func object() throws -> [String: Any] {
        guard let result = try JSONSerialization.jsonObject(with: payload) as? [String: Any] else { throw RDError.protocolViolation("Expected JSON object") }; return result
    }
}
public extension Data {
    mutating func appendBE<T: FixedWidthInteger>(_ value: T) { var v = value.bigEndian; Swift.withUnsafeBytes(of: &v) { append(contentsOf: $0) } }
}
/// Incremental parser. Never scans past corrupt bytes looking for another magic.
public final class FrameParser {
    private var buffer = [UInt8](), start = 0
    public init() { buffer.reserveCapacity(196624) }
    public func feed(_ input: Data) throws -> [Frame] {
        guard buffer.count - start + input.count <= 196624 else { throw RDError.resourceLimit("RDH1 receive buffer limit") }
        if start > 65536 { buffer.removeFirst(start); start = 0 }
        buffer.append(contentsOf: input); var out = [Frame]()
        while buffer.count - start >= 16 {
            let p = start
            guard buffer[p] == 82, buffer[p+1] == 68, buffer[p+2] == 72, buffer[p+3] == 49, buffer[p+4] == 1,
                  let kind = Kind(rawValue: buffer[p+5]), buffer[p+6] == 0, buffer[p+7] == 0 else { throw RDError.protocolViolation("Invalid RDH1 header") }
            func be(_ at: Int) -> UInt32 { (UInt32(buffer[at]) << 24) | (UInt32(buffer[at+1]) << 16) | (UInt32(buffer[at+2]) << 8) | UInt32(buffer[at+3]) }
            let seq = be(p+8), n = Int(be(p+12))
            guard n <= 131072 else { throw RDError.resourceLimit("RDH1 length limit") }
            if buffer.count - p < n + 16 { break }
            out.append(Frame(kind, sequence: seq, payload: Data(buffer[(p+16)..<(p+16+n)]))); start += n+16
        }
        if start == buffer.count { buffer.removeAll(keepingCapacity: true); start = 0 }
        return out
    }
}
public func jsonInteger(_ object: [String: Any], _ key: String, range: ClosedRange<Int>) throws -> Int {
    // NSNumber bridges bool and number alike: explicitly reject the JSON boolean type.
    guard let number = object[key] as? NSNumber, String(cString: number.objCType) != "c",
          number.doubleValue.isFinite, number.doubleValue.rounded(.towardZero) == number.doubleValue,
          number.doubleValue >= Double(range.lowerBound), number.doubleValue <= Double(range.upperBound) else { throw RDError.protocolViolation("Invalid JSON integer: \(key)") }
    return number.intValue
}
