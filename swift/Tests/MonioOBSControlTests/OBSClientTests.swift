import XCTest
@testable import MonioOBSControl

final class OBSClientTests: XCTestCase {
  func testAuthStringMatchesSpecVector() {
    // Reference computed independently: base64(sha256(base64(sha256(pw+salt)) + challenge)).
    let a = OBSClient.authString(password: "supersecretpassword", salt: "lM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI=",
                                 challenge: "+IxH4CnCiqpX1rM9scsNynZzbOe4KhDeYcTNS3PDaeY=")
    XCTAssertEqual(a, "1Ct943GAT+6YQUUX47Ia/ncufilbe6+oD6lY+5kaCu4=")  // obs-websocket protocol.md example
  }
  func testRefusesNonLoopbackAndNonAllowlisted() async throws {
    XCTAssertThrowsError(try OBSClient(password: "x", host: "192.168.1.5"))
    XCTAssertFalse(OBSClient.allowed.contains("StartRecord"))
    XCTAssertFalse(OBSClient.allowed.contains("StartStream"))
    XCTAssertFalse(OBSClient.allowed.contains("SetCurrentProgramScene"))
    let c = try OBSClient(password: "x")
    do { try await c.remove(inputUuid: "not-ours"); XCTFail() } catch { XCTAssertEqual(error as? OBSError, .notOurs("not-ours")) }
  }
}
