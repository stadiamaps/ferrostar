import CarPlay
import FerrostarCoreFFI
import MapKit
import Testing
@testable import FerrostarCarPlayUI

struct CPManeuverTests {
    @Test("Maneuver init from ferrostar")
    func maneuverInit() throws {
        let instruction = VisualInstruction(
            primaryContent: .init(
                text: "Maneuver instruction.",
                maneuverType: .turn,
                maneuverModifier: .sharpLeft,
                roundaboutExitDegrees: nil,
                laneInfo: [],
                exitNumbers: []
            ),
            secondaryContent: nil,
            subContent: nil,
            triggerDistanceBeforeManeuver: 0.0
        )
        let meters = Measurement(value: 1.0, unit: UnitLength.meters)

        let maneuver = instruction.maneuver(stepDuration: 10.0, stepDistance: meters)

        let symbolImage = try #require(maneuver.symbolImage)
        let imageAsset = try #require(symbolImage.imageAsset)
        let scale = UITraitCollection(displayScale: symbolImage.scale)
        let lightTraits = UITraitCollection(traitsFrom: [scale, UITraitCollection(userInterfaceStyle: .light)])
        let darkTraits = UITraitCollection(traitsFrom: [scale, UITraitCollection(userInterfaceStyle: .dark)])
        let lightImage = imageAsset.image(with: lightTraits)
        let darkImage = imageAsset.image(with: darkTraits)

        #expect(lightImage.renderingMode == .alwaysOriginal)
        #expect(darkImage.renderingMode == .alwaysOriginal)
        let lightData = try #require(lightImage.pngData())
        let darkData = try #require(darkImage.pngData())
        #expect(lightData != darkData)
        try expectColor(lightImage, white: false)
        try expectColor(darkImage, white: true)
        #expect(imageAsset.image(with: lightTraits).pngData() == lightData)

        #expect(maneuver.instructionVariants.first == "Maneuver instruction.")

        #expect(maneuver.initialTravelEstimates?.distanceRemaining == meters)
        if #available(iOS 17.4, *) {
            #expect(maneuver.initialTravelEstimates?.distanceRemainingToDisplay == meters)
        }
        #expect(maneuver.initialTravelEstimates?.timeRemaining == 10.0)
    }

    private func expectColor(_ image: UIImage, white: Bool) throws {
        let cgImage = try #require(image.cgImage)
        let context = try #require(CGContext(
            data: nil,
            width: cgImage.width,
            height: cgImage.height,
            bitsPerComponent: 8,
            bytesPerRow: cgImage.width * 4,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        context.draw(cgImage, in: CGRect(x: 0, y: 0, width: cgImage.width, height: cgImage.height))
        let pixelCount = cgImage.width * cgImage.height * 4
        let data = try #require(context.data)
        let pixels = data.bindMemory(to: UInt8.self, capacity: pixelCount)
        #expect(stride(from: 3, to: pixelCount, by: 4).contains { pixels[$0] > 0 })
        for offset in stride(from: 0, to: pixelCount, by: 4) {
            let expected: UInt8 = white ? pixels[offset + 3] : 0
            #expect(abs(Int(pixels[offset]) - Int(expected)) <= 1)
            #expect(abs(Int(pixels[offset + 1]) - Int(expected)) <= 1)
            #expect(abs(Int(pixels[offset + 2]) - Int(expected)) <= 1)
        }
    }
}
