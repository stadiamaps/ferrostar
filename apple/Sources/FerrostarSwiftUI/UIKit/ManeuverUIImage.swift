import FerrostarCoreFFI
import UIKit

/// A UIImage representation of the maneuver image.
/// This is used for CarPlay, but may have other uses.
public class ManeuverUIImage {
    let name: ManeuverImageName

    public init(maneuverType: ManeuverType, maneuverModifier: ManeuverModifier?) {
        name = ManeuverImageName(maneuverType: maneuverType, maneuverModifier: maneuverModifier)
    }

    public var uiImage: UIImage? {
        guard let image = UIImage(named: name.value, in: .module, with: nil) else { return nil }

        let asset = UIImageAsset()
        let scale = UITraitCollection(displayScale: image.scale)
        let lightTraits = UITraitCollection(traitsFrom: [scale, UITraitCollection(userInterfaceStyle: .light)])
        let darkTraits = UITraitCollection(traitsFrom: [scale, UITraitCollection(userInterfaceStyle: .dark)])
        let renderer = UIGraphicsImageRenderer(size: image.size, format: image.imageRendererFormat)
        for (traits, color) in [(lightTraits, UIColor.black), (darkTraits, UIColor.white)] {
            let variant = renderer.image { _ in
                image.withTintColor(color, renderingMode: .alwaysOriginal)
                    .draw(in: CGRect(origin: .zero, size: image.size))
            }
            asset.register(variant.withRenderingMode(.alwaysOriginal), with: traits)
        }
        return asset.image(with: lightTraits)
    }
}
