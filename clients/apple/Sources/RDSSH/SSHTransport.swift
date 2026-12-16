// SPDX-License-Identifier: Apache-2.0
import Foundation
import Dispatch
import RDCore
import CLibSSH2
#if os(Linux)
import Glibc
private let streamType=Int32(SOCK_STREAM.rawValue)
#else
import Darwin
private let streamType=SOCK_STREAM
#endif

public enum SSHError: Error, CustomStringConvertible {
    case failure(String), cancelled, untrustedHost(String), changedHost(expected:String,observed:String)
    public var description:String {
        switch self {
        case .failure(let s):return s
        case .cancelled:return "Disconnected"
        case .untrustedHost(let s):return "Host key is not trusted: \(s)"
        case .changedHost(let e,let o):return "HOST KEY CHANGED. Expected \(e); received \(o). Authentication was NOT attempted."
        }
    }
}
public struct SSHConfiguration {
    public var host:String, port:UInt16=22, username:String
    public var hostKeyPin:String? // SHA256:<base64 without padding>, verified before authentication.
    public var privateKey:Data?, passphrase:String="", password:String?
    public var remoteExecutable:String? // nil: standard rdhost subsystem. Never request a PTY.
    public var connectTimeout:Double=15
    public init(host:String,username:String) { self.host=host;self.username=username }
}
public enum HostKeyPin {
    public static func matches(_ lhs:String,_ rhs:String)->Bool {
        guard let a=decode(lhs),let b=decode(rhs) else { return false }
        var different:UInt8=0;for i in 0..<32 { different |= a[i]^b[i] };return different==0
    }
    public static func decode(_ text:String)->[UInt8]? {
        guard text.hasPrefix("SHA256:") else { return nil }
        let s=String(text.dropFirst(7));guard s.count>=43,s.count<=44 else { return nil }
        guard let d=Data(base64Encoded:s+String(repeating:"=",count:(4-s.count%4)%4)),d.count==32 else { return nil };return Array(d)
    }
}
private final class WriteBlock {
    let bytes:[UInt8],tag:String?;var offset=0
    init(_ data:Data,_ tag:String?) { bytes=Array(data);self.tag=tag }
}
/// Thread-safe bounded outbound queue. Only an unstarted TAIL can coalesce.
/// Key/button transitions are never dropped. An EAGAIN write retains identical bytes.
public final class OutboundQueue {
    private let lock=NSLock();private var queue=[WriteBlock](),bytes=0
    public let limit:Int
    public init(limit:Int=256*1024) { self.limit=limit }
    public var byteCount:Int { lock.lock();defer{lock.unlock()};return bytes }
    public func append(_ data:Data,tag:String?=nil) throws {
        lock.lock();defer{lock.unlock()}
        let removable=(tag != nil && queue.last?.tag==tag && queue.last?.offset==0) ? (queue.last?.bytes.count ?? 0):0
        guard bytes-removable+data.count<=limit else { throw RDError.resourceLimit("Outbound SSH queue full") }
        if removable>0 { bytes-=removable;queue.removeLast() }
        queue.append(WriteBlock(data,tag));bytes+=data.count
    }
    /// Test accessor; transport only takes ownership from its I/O worker.
    public func popForTesting()->Data? { guard let b=take() else{return nil};return Data(b.bytes) }
    fileprivate func take()->WriteBlock? { lock.lock();defer{lock.unlock()};guard !queue.isEmpty else{return nil};let b=queue.removeFirst();bytes-=b.bytes.count;return b }
}

/// libssh2 session and channel are NEVER accessed concurrently.
/// One worker blocks in poll(socket + wake socket) rather than timer-polling reads.
public final class SSHTransport: @unchecked Sendable {
    public var onReady:(() throws->Void)?, onData:((Data)throws->Void)?, onHeartbeat:(()throws->Void)?
    public var onDiagnostic:((String)->Void)?, onClose:((Error?)->Void)?
    public private(set) var negotiatedCipher=""
    private let config:SSHConfiguration, queue=DispatchQueue(label:"rdhost.ssh",qos:.userInitiated)
    private let out=OutboundQueue(), state=NSLock()
    private var stopped=false,started=false,wakeRead:Int32 = -1,wakeWrite:Int32 = -1
    private var sock:Int32 = -1,session:OpaquePointer?,channel:OpaquePointer?
    private static let initialized:Int32=libssh2_init(0)
    public init(_ config:SSHConfiguration) { self.config=config }
    public func start() {
        state.lock();guard !started else {state.unlock();return};started=true
        var pair:[Int32]=[-1,-1]
        if socketpair(AF_UNIX,streamType,0,&pair) != 0 { state.unlock();onClose?(SSHError.failure("wake socketpair failed"));return }
        wakeRead=pair[0];wakeWrite=pair[1]
        _=fcntl(wakeRead,F_SETFL,O_NONBLOCK);_=fcntl(wakeWrite,F_SETFL,O_NONBLOCK)
        state.unlock()
        queue.async { [self] in
            var result:Error?
            do { try run() } catch { result=error }
            cleanup();onClose?(result)
        }
    }
    public func send(_ data:Data,coalescing:String?=nil) throws {
        state.lock();let stop=stopped;state.unlock();guard !stop else{throw SSHError.cancelled}
        try out.append(data,tag:coalescing);wake()
    }
    public func cancel() { state.lock();stopped=true;state.unlock();wake() }
    private func wake() { state.lock();defer{state.unlock()};if wakeWrite>=0 { var b:UInt8=1;_=write(wakeWrite,&b,1) } }
    private func checkCancel() throws { state.lock();let stop=stopped;state.unlock();if stop{throw SSHError.cancelled} }
    private var now:Double { ProcessInfo.processInfo.systemUptime }
    private func reason(_ context:String)->SSHError {
        guard let s=session else{return .failure(context)}
        var text:UnsafeMutablePointer<CChar>?,n:Int32=0
        let code=libssh2_session_last_error(s,&text,&n,0)
        return .failure("\(context) (\(code)): \(text.map{String(cString:$0)} ?? "SSH error")")
    }
    private func waitSocket(events:Int16,deadline:Double) throws {
        try checkCancel();guard now<deadline else{throw SSHError.failure("SSH operation timed out")}
        var fds=[pollfd(fd:sock,events:events,revents:0),pollfd(fd:wakeRead,events:Int16(POLLIN),revents:0)]
        let ms=Int32(max(1,min(10000,(deadline-now)*1000))),n=poll(&fds,2,ms)
        if n<0 && errno != EINTR {throw SSHError.failure("poll failed: \(errno)")}
        if fds[1].revents & Int16(POLLIN) != 0 {var b=[UInt8](repeating:0,count:256);while b.withUnsafeMutableBytes({ read(wakeRead,$0.baseAddress,$0.count) })>0 {}}
        try checkCancel()
        if fds[0].revents & Int16(POLLNVAL) != 0 {throw SSHError.failure("Socket closed")}
    }
    private func waitSSH(_ deadline:Double) throws {
        let directions=session.map{libssh2_session_block_directions($0)} ?? 1
        var events:Int16=0
        if directions & LIBSSH2_SESSION_BLOCK_INBOUND != 0 {events |= Int16(POLLIN)}
        if directions & LIBSSH2_SESSION_BLOCK_OUTBOUND != 0 {events |= Int16(POLLOUT)}
        if events==0 {events=Int16(POLLIN)}
        try waitSocket(events:events,deadline:deadline)
    }
    private func retry(_ context:String,_ body:()->Int32) throws {
        let deadline=now+config.connectTimeout
        while true { try checkCancel();let rc=body();if rc==0{return};guard rc==LIBSSH2_ERROR_EAGAIN else{throw reason(context)};try waitSSH(deadline) }
    }
    private func connectSocket() throws {
        guard !config.host.isEmpty,!config.host.contains("\0"),!config.username.isEmpty,!config.username.contains("\0"),config.port>0 else{throw SSHError.failure("Invalid host/user/port")}
        var hints=addrinfo();hints.ai_family=AF_UNSPEC;hints.ai_socktype=streamType;hints.ai_protocol=Int32(IPPROTO_TCP)
        var addresses:UnsafeMutablePointer<addrinfo>?
        let rc=getaddrinfo(config.host,String(config.port),&hints,&addresses)
        guard rc==0 else{throw SSHError.failure("DNS: \(String(cString:gai_strerror(rc)))")};defer{if let a=addresses{freeaddrinfo(a)}}
        var current=addresses;let deadline=now+config.connectTimeout
        while let address=current {
            try checkCancel();let a=address.pointee;current=a.ai_next
            sock=socket(a.ai_family,a.ai_socktype,a.ai_protocol);if sock<0{continue}
            _=fcntl(sock,F_SETFL,O_NONBLOCK);_=fcntl(sock,F_SETFD,FD_CLOEXEC)
            var one:Int32=1;_=setsockopt(sock,Int32(IPPROTO_TCP),TCP_NODELAY,&one,socklen_t(MemoryLayout<Int32>.size))
            #if !os(Linux)
            _=setsockopt(sock,SOL_SOCKET,SO_NOSIGPIPE,&one,socklen_t(MemoryLayout<Int32>.size))
            #endif
            if connect(sock,a.ai_addr,a.ai_addrlen)==0{return}
            if errno==EINPROGRESS {
                try waitSocket(events:Int16(POLLOUT),deadline:deadline)
                var error:Int32=0,size=socklen_t(MemoryLayout<Int32>.size)
                _=getsockopt(sock,SOL_SOCKET,SO_ERROR,&error,&size);if error==0{return}
            }
            _=close(sock);sock = -1
        }
        throw SSHError.failure("Unable to connect to \(config.host):\(config.port)")
    }
    private func run() throws {
        guard Self.initialized==0 else{throw SSHError.failure("libssh2_init failed")}
        try connectSocket()
        guard let s=libssh2_session_init_ex(nil,nil,nil,nil) else{throw SSHError.failure("SSH allocation failed")};session=s
        libssh2_session_set_blocking(s,0);_=libssh2_session_flag(s,LIBSSH2_FLAG_SIGPIPE,0)
        let methods:[(Int32,String)]=[
            (LIBSSH2_METHOD_KEX,"curve25519-sha256,curve25519-sha256@libssh.org,ecdh-sha2-nistp256,diffie-hellman-group14-sha256"),
            (LIBSSH2_METHOD_HOSTKEY,"ssh-ed25519,ecdsa-sha2-nistp256,rsa-sha2-512,rsa-sha2-256"),
            (LIBSSH2_METHOD_CRYPT_CS,"aes128-gcm@openssh.com,aes256-gcm@openssh.com,aes128-ctr,aes256-ctr"),
            (LIBSSH2_METHOD_CRYPT_SC,"aes128-gcm@openssh.com,aes256-gcm@openssh.com,aes128-ctr,aes256-ctr"),
            (LIBSSH2_METHOD_MAC_CS,"hmac-sha2-256-etm@openssh.com,hmac-sha2-512-etm@openssh.com,hmac-sha2-256,hmac-sha2-512"),
            (LIBSSH2_METHOD_MAC_SC,"hmac-sha2-256-etm@openssh.com,hmac-sha2-512-etm@openssh.com,hmac-sha2-256,hmac-sha2-512"),
            (LIBSSH2_METHOD_COMP_CS,"none"),(LIBSSH2_METHOD_COMP_SC,"none")]
        for (method,value) in methods {guard libssh2_session_method_pref(s,method,value)==0 else{throw reason("SSH algorithm policy")}}
        try retry("SSH handshake"){libssh2_session_handshake(s,sock)}
        guard let hash=libssh2_hostkey_hash(s,LIBSSH2_HOSTKEY_HASH_SHA256) else{throw reason("Host fingerprint")}
        let observed="SHA256:"+Data(bytes:hash,count:32).base64EncodedString().replacingOccurrences(of:"=",with:"")
        guard let pin=config.hostKeyPin,!pin.isEmpty else{throw SSHError.untrustedHost(observed)}
        guard HostKeyPin.matches(pin,observed) else{throw SSHError.changedHost(expected:pin,observed:observed)}
        if let key=config.privateKey {
            guard key.count>0,key.count<=1024*1024 else{throw SSHError.failure("Private key size limit")}
            try key.withUnsafeBytes { raw in
                try retry("Public-key authentication") {libssh2_userauth_publickey_frommemory(s,config.username,config.username.utf8.count,nil,0,raw.bindMemory(to:CChar.self).baseAddress,key.count,config.passphrase)}
            }
        } else if let password=config.password {
            guard !password.contains("\0") else{throw SSHError.failure("Invalid password")}
            try retry("Password authentication"){libssh2_userauth_password_ex(s,config.username,UInt32(config.username.utf8.count),password,UInt32(password.utf8.count),nil)}
        } else {throw SSHError.failure("Import a private key or provide a password")}
        let deadline=now+config.connectTimeout
        while channel==nil {
            channel=libssh2_channel_open_ex(s,"session",7,2*1024*1024,32768,nil,0)
            if channel==nil {guard libssh2_session_last_errno(s)==LIBSSH2_ERROR_EAGAIN else{throw reason("Open session channel")};try waitSSH(deadline)}
        }
        let ch=channel!
        let request:String,argument:String
        if let path=config.remoteExecutable {
            guard path.hasPrefix("/"),!path.contains("\0"),!path.contains("\n") else{throw SSHError.failure("Remote executable must be an absolute path")}
            request="exec";argument="exec '"+path.replacingOccurrences(of:"'",with:"'\\''")+"' serve-stdio"
        } else {request="subsystem";argument="rdhost"}
        try retry("Start \(request)"){libssh2_channel_process_startup(ch,request,UInt32(request.utf8.count),argument,UInt32(argument.utf8.count))}
        negotiatedCipher=libssh2_session_methods(s,LIBSSH2_METHOD_CRYPT_SC).map{String(cString:$0)} ?? "unknown"
        try onReady?()
        var input=[UInt8](repeating:0,count:32768),stderr=[UInt8](repeating:0,count:4096)
        var active:WriteBlock?,heartbeat=now+10,lastRead=now
        while true {
            try checkCancel();var progressed=false,readNeedsWrite=false
            for _ in 0..<16 {
                let n=input.withUnsafeMutableBytes { raw in libssh2_channel_read_ex(ch,0,raw.bindMemory(to:CChar.self).baseAddress,raw.count) }
                if n>0 {lastRead=now;progressed=true;try onData?(Data(input[0..<n]))}
                else if n==0 || n==Int(LIBSSH2_ERROR_EAGAIN){
                    if n==Int(LIBSSH2_ERROR_EAGAIN),libssh2_session_block_directions(s) & LIBSSH2_SESSION_BLOCK_OUTBOUND != 0 {readNeedsWrite=true}
                    break
                }
                else {throw reason("SSH channel read")}
            }
            for _ in 0..<4 {
                let n=stderr.withUnsafeMutableBytes { raw in libssh2_channel_read_ex(ch,1,raw.bindMemory(to:CChar.self).baseAddress,raw.count) }
                if n>0 {progressed=true;onDiagnostic?(String(decoding:stderr[0..<min(n,2048)],as:UTF8.self))}
                else if n==0 || n==Int(LIBSSH2_ERROR_EAGAIN){
                    if n==Int(LIBSSH2_ERROR_EAGAIN),libssh2_session_block_directions(s) & LIBSSH2_SESSION_BLOCK_OUTBOUND != 0 {readNeedsWrite=true}
                    break
                }
                else {throw reason("SSH stderr read")}
            }
            for _ in 0..<16 {
                if active==nil{active=out.take()};guard let b=active else{break}
                let n=b.bytes.withUnsafeBytes { p in libssh2_channel_write_ex(ch,0,p.baseAddress!.advanced(by:b.offset).assumingMemoryBound(to:CChar.self),b.bytes.count-b.offset) }
                if n>0 {progressed=true;b.offset+=n;if b.offset==b.bytes.count{active=nil}}
                else if n==0 || n==Int(LIBSSH2_ERROR_EAGAIN){break}
                else {throw reason("SSH channel write")}
            }
            if libssh2_channel_eof(ch) != 0 {return}
            if now>=heartbeat {try onHeartbeat?();heartbeat=now+10}
            if now-lastRead>45 {throw SSHError.failure("No server response for 45 seconds")}
            if progressed {continue}
            var events=Int16(POLLIN)
            if readNeedsWrite{events |= Int16(POLLOUT)}
            if active != nil || out.byteCount>0 {
                let direction=libssh2_session_block_directions(s)
                if direction & LIBSSH2_SESSION_BLOCK_OUTBOUND != 0 || direction==0 {events |= Int16(POLLOUT)}
            }
            // Re-enter to send heartbeat at the deadline, without treating it as timeout.
            do {try waitSocket(events:events,deadline:heartbeat)}
            catch SSHError.failure(let why) where why=="SSH operation timed out" {continue}
        }
    }
    private func cleanup() {
        if let s=session {_=libssh2_session_disconnect_ex(s,11,"Client detached","")}
        if sock>=0 {_=shutdown(sock,Int32(SHUT_RDWR));_=close(sock);sock = -1}
        if let c=channel {_=libssh2_channel_free(c);channel=nil}
        if let s=session {_=libssh2_session_free(s);session=nil}
        state.lock();stopped=true
        if wakeRead>=0{_=close(wakeRead);wakeRead = -1};if wakeWrite>=0{_=close(wakeWrite);wakeWrite = -1};state.unlock()
    }
}
