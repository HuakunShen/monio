// Private HIServices window-ID helper kept OUT of the default `MonioAXRead` library build so
// downstream consumers (e.g. Kunkun) can link `MonioAXRead` without any private SPI symbol.
import ApplicationServices
import CoreGraphics

@_silgen_name("_AXUIElementGetWindow")
private func _AXUIElementGetWindow(_ element: AXUIElement, _ wid: UnsafeMutablePointer<CGWindowID>) -> AXError

public func privateAXWindowID(_ element: AXUIElement) -> CGWindowID? {
  var id: CGWindowID = 0
  return _AXUIElementGetWindow(element, &id) == .success ? id : nil
}
