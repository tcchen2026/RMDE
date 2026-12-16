// SPDX-License-Identifier: Apache-2.0
/// Independent, raw LZ4 blocks (NOT a frame or Apple's Compression framing).
/// The caller derives the exact output length from the validated 64x32 cell.
public enum LZ4Block {
    public static func decode(_ src: [UInt8], count: Int) throws -> [UInt8] {
        guard count > 0, count <= 4096, !src.isEmpty else { throw RDError.protocolViolation("LZ4 bounds") }
        var dst = [UInt8](repeating: 0, count: count), p = 0, d = 0
        func failure() -> RDError { .protocolViolation("Malformed or wrong-length LZ4 block") }
        func length(_ nibble: Int) throws -> Int {
            var n = nibble
            if n == 15 {
                while true {
                    guard p < src.count else { throw failure() }
                    let more = Int(src[p]); p += 1
                    n += more; guard n <= count else { throw failure() }
                    if more != 255 { break }
                }
            }; return n
        }
        while p < src.count {
            let token = Int(src[p]); p += 1
            let literals = try length(token >> 4)
            guard literals <= src.count - p, literals <= count - d else { throw failure() }
            for i in 0..<literals { dst[d+i] = src[p+i] }; p += literals; d += literals
            if p == src.count { guard d == count else { throw failure() }; return dst }
            guard p + 2 <= src.count else { throw failure() }
            let offset = Int(src[p]) | Int(src[p+1]) << 8; p += 2
            guard offset > 0, offset <= d else { throw failure() }
            let match = try length(token & 15) + 4
            guard match <= count - d else { throw failure() }
            // Forward copy intentionally supports overlapping LZ4 matches.
            for _ in 0..<match { dst[d] = dst[d-offset]; d += 1 }
        }
        throw failure()
    }
}
