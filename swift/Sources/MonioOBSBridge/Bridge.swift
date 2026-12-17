// OBS bridge: a loopback-only HTTP + WebSocket server that serves one small page and streams the subscribed
// tracks to it. In OBS you add a Browser Source whose URL is `publication.url`; no plugin and no driver.
//
// Security model (phase 1):
//  * bound to 127.0.0.1 only (`requiredInterfaceType = .loopback` plus a peer-address check), never a LAN address;
//  * every URL carries an unguessable 128-bit token that exists only while the publication is running;
//    stopping the publication revokes it at once and closes its sockets;
//  * `Host` must be the loopback address and a browser `Origin`, when present, must be the same origin (this stops a
//    random web page in the user's browser from opening the stream);
//  * read-only: the page cannot send commands, the server ignores everything but ping/close from clients;
//  * a publication carries exactly the tracks the user selected; nothing else on the hub is reachable.
import Foundation
import Network
import CryptoKit
import MonioMediaCore

public struct PublicationSpec: Sendable {
  public var video: String?
  public var audio: String?
  public init(video: String? = nil, audio: String? = nil) { self.video = video; self.audio = audio }
}

public final class Publication: @unchecked Sendable {
  public let id = UUID()
  public let token: String
  public let spec: PublicationSpec
  public fileprivate(set) var port: UInt16 = 0
  // The token lives in the URL fragment: a fragment is never sent in an HTTP request, so it stays out of logs and the
  // Referer; the page reads it and presents it as the WebSocket subprotocol.
  public var url: String { "http://127.0.0.1:\(port)/#\(token)" }
  fileprivate var conns: [ObjectIdentifier: WSConn] = [:]
  fileprivate init(token: String, spec: PublicationSpec) { self.token = token; self.spec = spec }
}

public final class BridgeServer: @unchecked Sendable {
  public let hub: MediaHub
  private let q = DispatchQueue(label: "monio.obsbridge")
  private var listener: NWListener?
  private var pubs: [String: Publication] = [:]  // by token (iteration only; lookups use constant-time `match`)
  public private(set) var port: UInt16 = 0
  /// Number of live viewer sockets across all publications.
  public var viewerCount: Int { q.sync { pubs.values.reduce(0) { $0 + $1.conns.count } } }

  public init(hub: MediaHub) { self.hub = hub }

  public func start() throws {
    let params = NWParameters.tcp
    params.requiredInterfaceType = .loopback
    let l = try NWListener(using: params, on: .any)
    l.newConnectionHandler = { [weak self] c in self?.accept(c) }
    let ready = DispatchSemaphore(value: 0)
    l.stateUpdateHandler = { [weak self] st in
      if case .ready = st { self?.port = l.port?.rawValue ?? 0; ready.signal() }
      if case .failed = st { ready.signal() }
    }
    l.start(queue: q)
    _ = ready.wait(timeout: .now() + 3)
    guard port != 0 else { throw MediaError.deviceUnavailable("bridge server did not start") }
    listener = l
  }

  public func stop() {
    q.sync { for p in pubs.values { for c in p.conns.values { c.close() } }; pubs.removeAll() }
    listener?.cancel(); listener = nil; port = 0
  }

  /// True while a listening socket exists. The Sample keeps it open only between Publish and Stop.
  public var isListening: Bool { listener != nil }

  /// Start publishing the chosen tracks. The returned URL is what goes into the OBS Browser Source.
  public func publish(_ spec: PublicationSpec) -> Publication {
    var bytes = [UInt8](repeating: 0, count: 16)
    _ = SecRandomCopyBytes(kSecRandomDefault, 16, &bytes)
    let p = Publication(token: bytes.map { String(format: "%02x", $0) }.joined(), spec: spec)
    p.port = port
    q.sync { pubs[p.token] = p }
    return p
  }

  /// Revoke the token and close every viewer of this publication.
  public func unpublish(_ p: Publication) {
    q.sync { if let x = pubs.removeValue(forKey: p.token) { for c in x.conns.values { c.close() } } }
  }

  // MARK: connections
  private func accept(_ c: NWConnection) {
    // Peer must be loopback (defence in depth on top of the interface restriction).
    if case let .hostPort(host, _) = c.endpoint {
      let s = "\(host)"
      if !(s.hasPrefix("127.") || s.hasPrefix("::1") || s == "localhost") { c.cancel(); return }
    }
    c.start(queue: q)
    readRequest(c, buf: Data())
  }

  private func readRequest(_ c: NWConnection, buf: Data) {
    c.receive(minimumIncompleteLength: 1, maximumLength: 16384) { [weak self] data, _, done, err in
      guard let self else { return }
      if err != nil || done && (data == nil || data!.isEmpty) { c.cancel(); return }
      var b = buf; if let d = data { b.append(d) }
      if b.count > 16384 { c.cancel(); return }
      guard let end = b.range(of: Data("\r\n\r\n".utf8)) else { self.readRequest(c, buf: b); return }
      let head = String(decoding: b[..<end.lowerBound], as: UTF8.self)
      self.route(c, head)
    }
  }

  private func respond(_ c: NWConnection, status: String, type: String = "text/plain", body: Data = Data(), extra: String = "") {
    let h = "HTTP/1.1 \(status)\r\nContent-Type: \(type)\r\nContent-Length: \(body.count)\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\(extra)\r\n"
    c.send(content: Data(h.utf8) + body, completion: .contentProcessed { _ in c.cancel() })
  }

  private func route(_ c: NWConnection, _ head: String) {
    let lines = head.components(separatedBy: "\r\n")
    let parts = (lines.first ?? "").split(separator: " ")
    guard parts.count >= 2, parts[0] == "GET" else { respond(c, status: "405 Method Not Allowed"); return }
    var hdr: [String: String] = [:]
    for l in lines.dropFirst() { if let i = l.firstIndex(of: ":") { hdr[l[..<i].lowercased()] = l[l.index(after: i)...].trimmingCharacters(in: .whitespaces) } }
    // Host must be the loopback address with our port (DNS-rebinding defence).
    let okHosts: Set<String> = ["127.0.0.1:\(port)", "localhost:\(port)"]
    guard let host = hdr["host"], okHosts.contains(host) else { respond(c, status: "403 Forbidden", body: Data("bad host".utf8)); return }
    if let origin = hdr["origin"], origin != "http://\(host)" , origin != "null" { respond(c, status: "403 Forbidden", body: Data("bad origin".utf8)); return }
    let path = String(parts[1]).split(separator: "?", maxSplits: 1).first.map(String.init) ?? "/"
    if path == "/" {
      // The page itself contains no secret and no media; the token arrives in the URL fragment, never here.
      respond(c, status: "200 OK", type: "text/html; charset=utf-8", body: Data(BridgePage.html().utf8),
              extra: "Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline' blob:; worker-src blob:; connect-src ws://127.0.0.1:\(port); img-src blob: data:; style-src 'unsafe-inline'\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\n")
    } else if path == "/ws", (hdr["upgrade"] ?? "").lowercased() == "websocket", let key = hdr["sec-websocket-key"] {
      // Token comes as subprotocol "monio.<token>"; compare in constant time against every live publication.
      let offered = (hdr["sec-websocket-protocol"] ?? "").split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }
      guard let proto = offered.first(where: { $0.hasPrefix("monio.") }), let pub = match(String(proto.dropFirst(6))) else {
        failures += 1
        let delay = min(Double(failures) * 0.25, 2.0)
        q.asyncAfter(deadline: .now() + delay) { self.respond(c, status: "401 Unauthorized") }
        return
      }
      if pub.conns.count >= 4 { respond(c, status: "503 Service Unavailable"); return }
      let acc = Data(Insecure.SHA1.hash(data: Data((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").utf8))).base64EncodedString()
      let h = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: \(acc)\r\nSec-WebSocket-Protocol: \(proto)\r\n\r\n"
      c.send(content: Data(h.utf8), completion: .contentProcessed { [weak self] e in
        guard let self, e == nil else { c.cancel(); return }
        self.attach(c, pub)
      })
    } else { respond(c, status: "404 Not Found") }
  }

  private var failures = 0
  /// Constant-time token lookup (no early exit on the first differing byte, no dictionary hit-test on the secret).
  private func match(_ t: String) -> Publication? {
    var found: Publication?
    let tb = Array(t.utf8)
    for p in pubs.values {
      let pb = Array(p.token.utf8)
      var diff = pb.count ^ tb.count
      for i in 0..<min(pb.count, tb.count) { diff |= Int(pb[i] ^ tb[i]) }
      if diff == 0 { found = p }
    }
    return found
  }

  private func attach(_ c: NWConnection, _ pub: Publication) {
    let ws = WSConn(c, queue: q)
    let key = ObjectIdentifier(ws)
    pub.conns[key] = ws
    ws.onClose = { [weak self, weak pub] in self?.q.async { pub?.conns[key] = nil } }
    ws.sendText("{\"hello\":1,\"video\":\(pub.spec.video != nil),\"audio\":\(pub.spec.audio != nil)}")
    do {
      if let v = pub.spec.video { ws.subs.append(try hub.subscribe(v, video: { [weak ws] f in ws?.offer(video: f) })) }
      if let a = pub.spec.audio { ws.subs.append(try hub.subscribe(a, audio: { [weak ws] ch in ws?.offer(audio: ch) })) }
    } catch { ws.close(); return }
    ws.readLoop()
  }

  // MARK: page
}

/// One viewer socket: latest-wins video slot, bounded audio queue, pings answered, everything else ignored.
final class WSConn: @unchecked Sendable {
  private let c: NWConnection
  private let q: DispatchQueue
  var subs: [Subscription] = []
  var onClose: (() -> Void)?
  private var closed = false
  private var sending = false
  private var pendingVideo: Data?
  private var audioQ: [Data] = []
  private var audioBytes = 0
  private let maxAudioBytes = 48000 * 2 * 4 / 2  // ~500 ms of stereo float32 at 48 kHz

  init(_ c: NWConnection, queue: DispatchQueue) { self.c = c; self.q = queue }

  func close() {
    q.async {
      if self.closed { return }
      self.closed = true
      self.subs.forEach { $0.cancel() }; self.subs.removeAll()
      self.c.cancel(); self.onClose?()
    }
  }

  private static func frame(opcode: UInt8, _ payload: Data) -> Data {
    var h = Data([0x80 | opcode])
    let n = payload.count
    if n < 126 { h.append(UInt8(n)) } else if n < 65536 { h.append(126); h.append(UInt8(n >> 8)); h.append(UInt8(n & 255)) }
    else { h.append(127); for i in (0..<8).reversed() { h.append(UInt8((n >> (8 * i)) & 255)) } }
    return h + payload
  }

  func sendText(_ s: String) { q.async { self.enqueueAudioLike(Self.frame(opcode: 1, Data(s.utf8))) } }

  func offer(video f: VideoFrame) {
    var p = Data([1]); p.append(be64(f.ptsNs)); p.append(be32(UInt32(f.width))); p.append(be32(UInt32(f.height))); p.append(f.data)
    let fr = Self.frame(opcode: 2, p)
    q.async { if !self.closed { self.pendingVideo = fr; self.pump() } }  // latest wins: an unsent older frame is replaced
  }
  func offer(audio a: AudioChunk) {
    var p = Data([2]); p.append(be64(a.ptsNs)); p.append(be32(UInt32(a.sampleRate))); p.append(be16(UInt16(a.channels))); p.append(be32(UInt32(a.frames))); p.append(a.data)
    let fr = Self.frame(opcode: 2, p)
    q.async { if !self.closed { self.enqueueAudioLike(fr) } }
  }
  private func enqueueAudioLike(_ fr: Data) {
    audioQ.append(fr); audioBytes += fr.count
    while audioBytes > maxAudioBytes, audioQ.count > 1 { audioBytes -= audioQ.removeFirst().count }  // drop oldest: never grow
    pump()
  }
  private func pump() {
    guard !sending, !closed else { return }
    let next: Data
    if !audioQ.isEmpty { next = audioQ.removeFirst(); audioBytes -= next.count }
    else if let v = pendingVideo { next = v; pendingVideo = nil }
    else { return }
    sending = true
    c.send(content: next, completion: .contentProcessed { [weak self] e in
      guard let self else { return }
      self.q.async { self.sending = false; if e != nil { self.close() } else { self.pump() } }
    })
  }

  /// Read client frames only to answer ping and notice close.
  func readLoop() {
    c.receive(minimumIncompleteLength: 2, maximumLength: 4096) { [weak self] d, _, done, err in
      guard let self else { return }
      if err != nil || done { self.close(); return }
      if let d, d.count >= 2 {
        let op = d[0] & 0x0F
        if op == 8 { self.close(); return }
        if op == 9 { self.q.async { self.enqueueAudioLike(Self.frame(opcode: 10, Data())) } }
      }
      self.readLoop()
    }
  }
}

func be64(_ v: UInt64) -> Data { Data((0..<8).reversed().map { UInt8((v >> (8 * UInt64($0))) & 255) }) }
func be32(_ v: UInt32) -> Data { Data((0..<4).reversed().map { UInt8((v >> (8 * UInt32($0))) & 255) }) }
func be16(_ v: UInt16) -> Data { Data([UInt8(v >> 8), UInt8(v & 255)]) }
