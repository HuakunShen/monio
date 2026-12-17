// obs-websocket v5 client for the Sample's "Add to OBS". Deliberately tiny and restrictive (design D8):
//  * loopback only; the user enables the OBS server and provides the password (never read from OBS's config);
//  * an allowlist of requests: it can read, create ONE browser input, and later change/remove only inputs it created;
//  * it never starts/stops streaming or recording, never switches scenes, never touches other inputs.
import CryptoKit
import Foundation

public enum OBSError: Error, Equatable {
  case notLoopback, connectFailed(String), authFailed, refused(String), notOurs(String), protocolError(String)
}

public final class OBSClient: @unchecked Sendable {
  public static let allowed: Set<String> = ["GetVersion", "GetSceneList", "GetInputList", "CreateInput", "SetInputSettings", "RemoveInput"]
  private let url: URL, password: String
  private var task: URLSessionWebSocketTask?
  private var ours = Set<String>()  // inputUuid values this client created
  private var nextID = 0

  public init(port: Int = 4455, password: String, host: String = "127.0.0.1") throws {
    guard host == "127.0.0.1" || host == "localhost" || host == "::1" else { throw OBSError.notLoopback }
    url = URL(string: "ws://\(host):\(port)")!
    self.password = password
  }

  /// Compute the obs-websocket v5 authentication string.
  public static func authString(password: String, salt: String, challenge: String) -> String {
    let secret = Data(SHA256.hash(data: Data((password + salt).utf8))).base64EncodedString()
    return Data(SHA256.hash(data: Data((secret + challenge).utf8))).base64EncodedString()
  }

  public func connect() async throws {
    let t = URLSession.shared.webSocketTask(with: url); task = t; t.resume()
    guard case let .string(hello) = try await t.receive(), let h = try? obj(hello), (h["op"] as? Int) == 0,
          let d = h["d"] as? [String: Any] else { throw OBSError.protocolError("no Hello") }
    var ident: [String: Any] = ["rpcVersion": 1]
    if let a = d["authentication"] as? [String: Any], let ch = a["challenge"] as? String, let salt = a["salt"] as? String {
      ident["authentication"] = Self.authString(password: password, salt: salt, challenge: ch)
    }
    try await send(["op": 1, "d": ident])
    do {
      guard case let .string(r) = try await t.receive(), let o = try? obj(r), (o["op"] as? Int) == 2 else { throw OBSError.authFailed }
    } catch { throw OBSError.authFailed }
  }

  public func close() { task?.cancel(with: .goingAway, reason: nil); task = nil }

  public func version() async throws -> String {
    let r = try await request("GetVersion", [:])
    return r["obsVersion"] as? String ?? "?"
  }
  public func sceneNames() async throws -> [String] {
    let r = try await request("GetSceneList", [:])
    return (r["scenes"] as? [[String: Any]])?.compactMap { $0["sceneName"] as? String } ?? []
  }
  public func inputNames() async throws -> [String] {
    let r = try await request("GetInputList", [:])
    return (r["inputs"] as? [[String: Any]])?.compactMap { $0["inputName"] as? String } ?? []
  }

  /// Creates a Browser Source in `scene`. Refuses to reuse an existing input name (never overwrites the user's sources).
  @discardableResult
  public func addBrowserSource(scene: String, name: String, url: String, width: Int = 1280, height: Int = 720) async throws -> String {
    if try await inputNames().contains(name) { throw OBSError.refused("an input named \(name) already exists") }
    let r = try await request("CreateInput", [
      "sceneName": scene, "inputName": name, "inputKind": "browser_source", "sceneItemEnabled": true,
      "inputSettings": ["url": url, "width": width, "height": height, "reroute_audio": true, "fps": 30],
    ])
    guard let uuid = r["inputUuid"] as? String else { throw OBSError.protocolError("no inputUuid") }
    ours.insert(uuid)
    return uuid
  }
  /// Point our own input at a new URL (OBS reloads the page). Only for inputs this client created.
  public func updateURL(inputUuid: String, url: String) async throws {
    guard ours.contains(inputUuid) else { throw OBSError.notOurs(inputUuid) }
    _ = try await request("SetInputSettings", ["inputUuid": inputUuid, "inputSettings": ["url": url], "overlay": true])
  }
  public func remove(inputUuid: String) async throws {
    guard ours.contains(inputUuid) else { throw OBSError.notOurs(inputUuid) }
    _ = try await request("RemoveInput", ["inputUuid": inputUuid]); ours.remove(inputUuid)
  }

  // MARK: wire
  private func request(_ type: String, _ data: [String: Any]) async throws -> [String: Any] {
    guard Self.allowed.contains(type) else { throw OBSError.refused(type) }
    guard let t = task else { throw OBSError.connectFailed("not connected") }
    nextID += 1; let id = "m\(nextID)"
    try await send(["op": 6, "d": ["requestType": type, "requestId": id, "requestData": data]])
    while true {
      guard case let .string(s) = try await t.receive(), let o = try? obj(s) else { throw OBSError.protocolError("bad frame") }
      guard (o["op"] as? Int) == 7, let d = o["d"] as? [String: Any], (d["requestId"] as? String) == id else { continue }
      let st = d["requestStatus"] as? [String: Any]
      guard (st?["result"] as? Bool) == true else { throw OBSError.refused("\(type): \(st?["comment"] as? String ?? "failed")") }
      return d["responseData"] as? [String: Any] ?? [:]
    }
  }
  private func send(_ o: [String: Any]) async throws {
    let d = try JSONSerialization.data(withJSONObject: o)
    try await task?.send(.string(String(decoding: d, as: UTF8.self)))
  }
  private func obj(_ s: String) throws -> [String: Any] {
    (try JSONSerialization.jsonObject(with: Data(s.utf8)) as? [String: Any]) ?? [:]
  }
}
