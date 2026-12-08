import FerrostarCoreFFI
import SnapshotTesting
import SwiftUI
import XCTest
@testable import FerrostarSwiftUI

final class ManeuverUIImageTests: XCTestCase {
    func testLightMode() throws {
        try assertIcons(style: .light)
    }

    func testDarkMode() throws {
        try assertIcons(style: .dark)
    }

    private func assertIcons(style: UIUserInterfaceStyle, testName: String = #function) throws {
        let maneuvers: [(ManeuverType, ManeuverModifier?)] = [
            (.turn, .left), (.turn, .right), (.turn, .sharpLeft),
            (.turn, .uTurn), (.depart, nil), (.arrive, nil),
            (.merge, .slightLeft), (.fork, .right), (.continue, .straight),
        ]
        let images = try maneuvers.map { type, modifier in
            try XCTUnwrap(ManeuverUIImage(maneuverType: type, maneuverModifier: modifier).uiImage)
        }
        let view = LazyVGrid(columns: Array(repeating: GridItem(.fixed(40)), count: 3), spacing: 16) {
            ForEach(images.indices, id: \.self) { index in
                Image(uiImage: images[index])
                    .renderingMode(.original)
                    .frame(width: 40, height: 40)
            }
        }
        .padding(16)
        .background(Color(uiColor: .systemBackground))

        assertSnapshot(
            of: view,
            as: .image(
                layout: .fixed(width: 168, height: 184),
                traits: UITraitCollection(userInterfaceStyle: style)
            ),
            testName: testName
        )
    }
}
