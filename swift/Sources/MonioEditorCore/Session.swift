// A value-type edit session: apply, undo, redo with bounded history. Copying a session copies its history.
import Foundation

public enum EditCommand: Equatable, Sendable {
  case add(EditOp)
  case remove(index: Int)
  case replace(index: Int, EditOp)
  case setRender(RenderSettings)
  /// Several commands as one undo step; if any fails, nothing changes.
  case batch([EditCommand])
}

public enum EditSessionError: Error, Equatable {
  case invalidOp([EditProblem])
  case indexOutOfRange(Int)
}

public struct EditSession: Equatable, Sendable {
  public private(set) var project: EditProject
  public private(set) var undoStack: [EditProject] = []
  public private(set) var redoStack: [EditProject] = []
  public let maxDepth: Int

  public init(project: EditProject, maxDepth: Int = 100) { self.project = project; self.maxDepth = max(1, maxDepth) }

  public var canUndo: Bool { !undoStack.isEmpty }
  public var canRedo: Bool { !redoStack.isEmpty }

  /// Validates the op itself; an invalid command changes nothing (no history entry either).
  public mutating func apply(_ cmd: EditCommand) throws {
    var next = project
    try Self.apply(cmd, to: &next)
    if next == project { return }
    push(&undoStack, project)
    redoStack.removeAll()
    project = next
  }

  /// Applies one command to a project value. A batch works on a copy, so a failure part-way leaves it untouched.
  private static func apply(_ cmd: EditCommand, to next: inout EditProject) throws {
    switch cmd {
    case .add(let op):
      let p = op.problems(index: next.ops.count)
      if !p.isEmpty { throw EditSessionError.invalidOp(p) }
      next.ops.append(op)
    case .remove(let i):
      guard next.ops.indices.contains(i) else { throw EditSessionError.indexOutOfRange(i) }
      next.ops.remove(at: i)
    case .replace(let i, let op):
      guard next.ops.indices.contains(i) else { throw EditSessionError.indexOutOfRange(i) }
      let p = op.problems(index: i)
      if !p.isEmpty { throw EditSessionError.invalidOp(p) }
      next.ops[i] = op
    case .setRender(let r): next.render = r
    case .batch(let cmds):
      var copy = next
      for c in cmds { try apply(c, to: &copy) }
      next = copy
    }
  }

  @discardableResult
  public mutating func undo() -> Bool {
    guard let prev = undoStack.popLast() else { return false }
    push(&redoStack, project)
    project = prev
    return true
  }

  @discardableResult
  public mutating func redo() -> Bool {
    guard let next = redoStack.popLast() else { return false }
    push(&undoStack, project)
    project = next
    return true
  }

  private func push(_ stack: inout [EditProject], _ p: EditProject) {
    stack.append(p)
    if stack.count > maxDepth { stack.removeFirst(stack.count - maxDepth) }
  }
}
