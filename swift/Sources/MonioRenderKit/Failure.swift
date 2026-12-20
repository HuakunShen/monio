// The closed set of failure codes every command and tool reports. Callers branch on `code`, never on `message`.
import Foundation
import MonioEditorCore
import MonioEditorRender

public enum FailureCode: String, Sendable {
  case usage, badArgument
  case notFound, pathOutsideRoot, wrongFileType, insideRecording, destinationExists, tooLarge
  case notARecording, sourceIncomplete, sourceMissing, sourceUnreadable
  case notAProject, unsupportedVersion, badRecordingPath, invalidProject
  case backgroundImageUnreadable, backgroundImageTooLarge
  case emptyOutput, cancelled, exportFailed, writeFailed, internalError
}

public struct Failure: Error {
  public let code: FailureCode
  public let message: String
  public let problems: [EditProblem]

  public init(_ code: FailureCode, _ message: String, problems: [EditProblem] = []) {
    self.code = code; self.message = message; self.problems = problems
  }

  var json: [String: Any] {
    var out: [String: Any] = ["code": code.rawValue, "message": message]
    if !problems.isEmpty { out["problems"] = problems.map { problemJSON($0) } }
    return out
  }

  static func from(_ error: Error) -> Failure {
    switch error {
    case let f as Failure: return f
    case let e as ExportError:
      switch e {
      case .sourceMissing(let what): return Failure(.sourceMissing, "the recording is missing \(what)")
      case .sourceUnreadable(let what): return Failure(.sourceUnreadable, "\(what) could not be read")
      case .sourceIncomplete: return Failure(.sourceIncomplete, "the recording is not complete")
      case .invalidProject(let p): return Failure(.invalidProject, "the edit project is not valid", problems: p)
      case .destinationExists(let url): return Failure(.destinationExists, "\(url.lastPathComponent) already exists")
      case .emptyOutput: return Failure(.emptyOutput, "the edits leave nothing to export")
      case .cancelled: return Failure(.cancelled, "cancelled")
      case .exportFailed(let why): return Failure(.exportFailed, why)
      case .backgroundImageUnreadable(let path):
        return Failure(.backgroundImageUnreadable, "the background image \(path) is missing or not a readable image")
      case .backgroundImageTooLarge(let path):
        return Failure(.backgroundImageTooLarge, "the background image \(path) is too large")
      }
    default: return Failure(.internalError, "\(error)")
    }
  }
}

func problemJSON(_ p: EditProblem) -> [String: Any] {
  var out: [String: Any] = ["code": p.code, "message": p.message]
  if let i = p.opIndex { out["opIndex"] = i }
  return out
}
