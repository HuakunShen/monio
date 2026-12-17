// The seams between Studio and the host SDK. The real types (HostHandle, MonioHostClient) sit behind two small
// protocols so the view models can be tested with a fake host and a call-counting client, with no process and no socket.

import Foundation
import MonioHostClient
import MonioHostHandle

/// What Studio needs from a connected client: identity and one blocking call. Every `record.*` request goes through it.
protocol StudioHostClient: AnyObject {
  var hostId: String { get }
  var hostVersion: String { get }
  func call(_ method: String, _ params: [String: Any]) throws -> Any
  func close()
}

extension MonioHostClient: StudioHostClient {}

extension StudioHostClient {
  /// A call whose reply must be a JSON object.
  func callObject(_ method: String, _ params: [String: Any] = [:]) throws -> [String: Any] {
    guard let object = try call(method, params) as? [String: Any] else {
      throw MonioHostClientError.protocolViolation("\(method) did not return an object")
    }
    return object
  }
}

/// One host child process owned by Studio.
protocol StudioHost: AnyObject {
  var generation: UInt64 { get }
  var pid: Int32 { get }
  var isRunning: Bool { get }
  func connect(label: String) throws -> StudioHostClient
  func restart() throws -> UInt64
  func stop() throws
  func onEvent(_ handler: @escaping @Sendable (HostEvent) -> Void)
}

protocol StudioHostFactory {
  func start(binary: URL, runtimeDir: URL, arguments: [String]) throws -> StudioHost
}

/// The real thing: a `HostHandle` (token over fd 3, never on disk).
final class RealStudioHost: StudioHost {
  private let handle: HostHandle
  init(handle: HostHandle) { self.handle = handle }
  var generation: UInt64 { handle.generation }
  var pid: Int32 { handle.pid }
  var isRunning: Bool { handle.isRunning }
  func connect(label: String) throws -> StudioHostClient { try handle.connect(label: label) }
  func restart() throws -> UInt64 { try handle.restart() }
  func stop() throws { try handle.stop() }
  func onEvent(_ handler: @escaping @Sendable (HostEvent) -> Void) { handle.onEvent(handler) }
}

struct RealStudioHostFactory: StudioHostFactory {
  func start(binary: URL, runtimeDir: URL, arguments: [String]) throws -> StudioHost {
    let options = HostOptions(hostBinary: binary, runtimeDir: runtimeDir, extraArguments: arguments)
    return RealStudioHost(handle: try HostHandle.start(options))
  }
}
