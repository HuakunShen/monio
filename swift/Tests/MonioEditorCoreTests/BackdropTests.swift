import Foundation
import MonioEditorCore
import MonioRecordManifest
import XCTest

final class BackdropTests: XCTestCase {
  private let oldJSON = """
    {"schema":"monio.edit","version":1,"recordingId":"a","recordingPath":"a.rec","ops":[],
     "render":{"background":{"r":0.1,"g":0.2,"b":0.3,"a":1},"padding":40,"cornerRadius":8,
               "shadow":{"radius":10,"offsetY":4,"opacity":0.5}}}
    """

  func testOldProjectDecodesAndSavesWithoutNewFields() throws {
    let p = try EditProjectCodec.decode(Data(oldJSON.utf8))
    XCTAssertNil(p.render.gradient)
    XCTAssertNil(p.render.backgroundImage)
    XCTAssertEqual(p.render, RenderSettings(background: RGBA(r: 0.1, g: 0.2, b: 0.3), padding: 40, cornerRadius: 8,
                                            shadow: ShadowSettings(radius: 10, offsetY: 4, opacity: 0.5)))
    let saved = String(decoding: try EditProjectCodec.encode(p), as: UTF8.self)
    XCTAssertFalse(saved.contains("gradient"))
    XCTAssertFalse(saved.contains("backgroundImage"))
  }

  func testNewFieldsRoundTripAndAngleIsOptional() throws {
    var p = try EditProjectCodec.decode(Data(oldJSON.utf8))
    p.render.gradient = BackdropGradient(colors: [.black, .white, .red], angle: 30)
    p.render.backgroundImage = "art/desk.png"
    XCTAssertEqual(try EditProjectCodec.decode(EditProjectCodec.encode(p)), p)
    let g = try JSONDecoder().decode(BackdropGradient.self, from: Data(#"{"colors":[{"r":0,"g":0,"b":0,"a":1},{"r":1,"g":1,"b":1,"a":1}]}"#.utf8))
    XCTAssertEqual(g.angle, 90)
  }

  func testValidationRefusesEscapingImagePaths() {
    for bad in ["/etc/x.png", "../x.png", "a/../../x.png", "a/..", "", "a\0.png"] {
      XCTAssertEqual(RenderSettings(backgroundImage: bad).backdropProblems.map(\.code), ["badBackgroundImage"], bad)
    }
    for good in ["x.png", "art/x.png", "./x.png", "..x.png"] {
      XCTAssertEqual(RenderSettings(backgroundImage: good).backdropProblems, [], good)
    }
  }

  func testValidationOfGradients() {
    func codes(_ g: BackdropGradient) -> [String] { RenderSettings(gradient: g).backdropProblems.map(\.code) }
    XCTAssertEqual(codes(BackdropGradient(colors: [.black, .white])), [])
    XCTAssertEqual(codes(BackdropGradient(colors: [.black])), ["badGradient"])
    XCTAssertEqual(codes(BackdropGradient(colors: Array(repeating: .black, count: 17))), ["badGradient"])
    XCTAssertEqual(codes(BackdropGradient(colors: [.black, RGBA(r: 2, g: 0, b: 0)])), ["badGradient"])
    XCTAssertEqual(codes(BackdropGradient(colors: [.black, .white], angle: .infinity)), ["badGradient"])
  }
}
