import CoreLocation
import FerrostarCoreFFI
import SnapshotTesting
import XCTest
@testable import FerrostarCore

let errorBody = Data("""
{
    "error": "No valid authentication provided."
}
""".utf8)
let errorResponse = HTTPURLResponse(
    url: valhallaEndpointUrl,
    statusCode: 401,
    httpVersion: "HTTP/1.1",
    headerFields: ["Content-Type": "application/json"]
)!

// Mocked route
let mockGeom = [GeographicCoordinate(lat: 0, lng: 0), GeographicCoordinate(lat: 1, lng: 1)]
let instructionContent = VisualInstructionContent(
    text: "Sail straight",
    maneuverType: .depart,
    maneuverModifier: .straight,
    roundaboutExitDegrees: nil,
    laneInfo: nil,
    exitNumbers: []
)
let mockRoute = Route(
    geometry: mockGeom,
    bbox: BoundingBox(sw: mockGeom.first!, ne: mockGeom.last!),
    distance: 1,
    waypoints: mockGeom.map { Waypoint(coordinate: $0, kind: .break) },
    steps: [RouteStep(
        geometry: mockGeom,
        distance: 1,
        duration: 0,
        roadName: "foo road",
        exits: [],
        instruction: "Sail straight", // 🏴‍☠️⛵️
        visualInstructions: [VisualInstruction(
            primaryContent: instructionContent,
            secondaryContent: nil,
            subContent: nil,
            triggerDistanceBeforeManeuver: 42
        )],
        spokenInstructions: [],
        annotations: nil,
        incidents: [],
        drivingSide: .left,
        roundaboutExitNumber: nil
    )]
)

let manualAdvanceConfig = SwiftNavigationControllerConfig(
    waypointAdvance: .waypointWithinRange(100.0),
    stepAdvanceCondition: stepAdvanceManual(),
    arrivalStepAdvanceCondition: stepAdvanceManual(),
    routeDeviationTracking: .none,
    snappedLocationCourseFiltering: .raw
)

/// Mocked route adapters
let mockPOSTRouteAdapter = RouteAdapter(
    requestGenerator: MockPOSTRouteRequestGenerator(),
    responseParser: MockRouteResponseParser(routes: [mockRoute])
)

let mockGETRouteAdapter = RouteAdapter(
    requestGenerator: MockGETRouteRequestGenerator(),
    responseParser: MockRouteResponseParser(routes: [mockRoute])
)

private final class MockPOSTRouteRequestGenerator: RouteRequestGenerator {
    func generateRequest(userLocation _: UserLocation, waypoints _: [Waypoint]) throws -> RouteRequest {
        RouteRequest.httpPost(url: valhallaEndpointUrl.absoluteString, headers: [:], body: Data())
    }
}

private final class MockGETRouteRequestGenerator: RouteRequestGenerator {
    func generateRequest(userLocation _: UserLocation, waypoints _: [Waypoint]) throws -> RouteRequest {
        RouteRequest.httpGet(url: valhallaEndpointUrl.absoluteString, headers: [:])
    }
}

private final class MockRouteResponseParser: RouteResponseParser {
    private let routes: [Route]

    init(routes: [Route]) {
        self.routes = routes
    }

    func parseResponse(response _: Data) throws -> [Route] {
        routes
    }
}

/// CustomRouteProvider demo implementation.
///
/// This protocol is used for route generation that doesn't have a clear request/response pattern
/// (ex: local route generation).
private class MockCustomRouteProvider: CustomRouteProvider {
    private let routes: [Route]
    private let expectation: XCTestExpectation

    init(routes: [Route], expectation: XCTestExpectation) {
        self.routes = routes
        self.expectation = expectation
    }

    func getRoutes(userLocation _: UserLocation, waypoints _: [Waypoint]) async throws -> [Route] {
        expectation.fulfill()
        return routes
    }
}

private final class MockWidgetProvider: WidgetProviding {
    private(set) var updateCount = 0
    private(set) var terminateCount = 0
    var onTerminate: (() -> Void)?

    func update(
        visualInstruction _: VisualInstruction,
        spokenInstruction _: SpokenInstruction?,
        tripProgress _: TripProgress
    ) {
        updateCount += 1
    }

    func terminate() {
        terminateCount += 1
        onTerminate?()
    }
}

final class FerrostarCoreTests: XCTestCase {
    func test401UnauthorizedRouteResponse() async throws {
        let mockSession = MockURLSession()
        mockSession.registerMock(
            forMethod: "POST",
            andURL: valhallaEndpointUrl,
            withData: errorBody,
            andResponse: errorResponse
        )

        let routeAdapter = RouteAdapter(
            requestGenerator: MockPOSTRouteRequestGenerator(),
            responseParser: MockRouteResponseParser(routes: [])
        )

        let core = FerrostarCore(
            routeAdapter: routeAdapter,
            locationProvider: SimulatedLocationProvider(),
            navigationControllerConfig: .init(
                waypointAdvance: .waypointWithinRange(100.0),
                stepAdvanceCondition: stepAdvanceManual(),
                arrivalStepAdvanceCondition: stepAdvanceManual(),
                routeDeviationTracking: .none,
                snappedLocationCourseFiltering: .raw
            ),
            networkSession: mockSession
        )

        do {
            // Tests that the core generates a request and attempts to process it, but throws due to the mocked network
            // layer
            _ = try await core.getRoutes(
                initialLocation: UserLocation(
                    coordinates: GeographicCoordinate(lat: 60.5347155, lng: -149.543469),
                    horizontalAccuracy: 0,
                    courseOverGround: nil,
                    timestamp: Date(),
                    speed: nil
                ),
                waypoints: [Waypoint(
                    coordinate: GeographicCoordinate(lat: 60.5349908, lng: -149.5485806),
                    kind: .break
                )]
            )
            XCTFail("Expected an error")
        } catch let FerrostarCoreError.httpStatusCode(statusCode) {
            XCTAssertEqual(statusCode, 401)
        }
    }

    @MainActor
    func test200MockPOSTRouteResponse() async throws {
        let mockSession = MockURLSession()
        mockSession.registerMock(
            forMethod: "POST",
            andURL: valhallaEndpointUrl,
            withData: Data(),
            andResponse: successfulJSONResponse
        )

        let core = FerrostarCore(
            routeAdapter: mockPOSTRouteAdapter,
            locationProvider: SimulatedLocationProvider(),
            navigationControllerConfig: .init(
                waypointAdvance: .waypointWithinRange(100.0),
                stepAdvanceCondition: stepAdvanceManual(),
                arrivalStepAdvanceCondition: stepAdvanceManual(),
                routeDeviationTracking: .none,
                snappedLocationCourseFiltering: .raw
            ),
            networkSession: mockSession
        )

        // Tests that the core generates a request and then the mocked parser returns the expected routes
        let routes = try await core.getRoutes(
            initialLocation: UserLocation(
                coordinates: GeographicCoordinate(lat: 60.5347155, lng: -149.543469),
                horizontalAccuracy: 0,
                courseOverGround: nil,
                timestamp: Date(),
                speed: nil
            ),
            waypoints: [Waypoint(coordinate: GeographicCoordinate(lat: 60.5349908, lng: -149.5485806), kind: .break)]
        )
        assertSnapshot(of: routes, as: .dump)
    }

    @MainActor
    func test200MockGETRouteResponse() async throws {
        let mockSession = MockURLSession()
        mockSession.registerMock(
            forMethod: "GET",
            andURL: valhallaEndpointUrl,
            withData: Data(),
            andResponse: successfulJSONResponse
        )

        let core = FerrostarCore(
            routeAdapter: mockGETRouteAdapter,
            locationProvider: SimulatedLocationProvider(),
            navigationControllerConfig: .init(
                waypointAdvance: .waypointWithinRange(100.0),
                stepAdvanceCondition: stepAdvanceManual(),
                arrivalStepAdvanceCondition: stepAdvanceManual(),
                routeDeviationTracking: .none,
                snappedLocationCourseFiltering: .raw
            ),
            networkSession: mockSession
        )

        // Tests that the core generates a request and then the mocked parser returns the expected routes
        let routes = try await core.getRoutes(
            initialLocation: UserLocation(
                coordinates: GeographicCoordinate(lat: 60.5347155, lng: -149.543469),
                horizontalAccuracy: 0,
                courseOverGround: nil,
                timestamp: Date(),
                speed: nil
            ),
            waypoints: [Waypoint(coordinate: GeographicCoordinate(lat: 60.5349908, lng: -149.5485806), kind: .break)]
        )
        assertSnapshot(of: routes, as: .dump)
    }

    @MainActor
    func testValhallaCostingOptionsJSON() async throws {
        let mockSession = MockURLSession()
        mockSession.registerMock(
            forMethod: "POST",
            andURL: valhallaEndpointUrl,
            withData: sampleRouteData,
            andResponse: successfulJSONResponse
        )

        // The main feature of this test is that it uses this constructor,
        // which can throw, and similarly getRoutes may not always work with invalid input
        let core = try FerrostarCore(
            wellKnownRouteProvider: .valhalla(
                endpointUrl: valhallaEndpointUrl.absoluteString,
                profile: "low_speed_vehicle"
            )
            .withJsonOptions(options: ["costing_options": ["low_speed_vehicle": ["vehicle_type": "golf_cart"]]]),
            locationProvider: SimulatedLocationProvider(),
            navigationControllerConfig: .init(
                waypointAdvance: .waypointWithinRange(100.0),
                stepAdvanceCondition: stepAdvanceManual(),
                arrivalStepAdvanceCondition: stepAdvanceManual(),
                routeDeviationTracking: .none,
                snappedLocationCourseFiltering: .raw
            ),
            networkSession: mockSession
        )

        // Tests that the core generates a request and then the mocked parser returns the expected routes
        let routes = try await core.getRoutes(
            initialLocation: UserLocation(
                coordinates: GeographicCoordinate(lat: 60.5347155, lng: -149.543469),
                horizontalAccuracy: 0,
                courseOverGround: nil,
                timestamp: Date(),
                speed: nil
            ),
            waypoints: [Waypoint(coordinate: GeographicCoordinate(lat: 60.5349908, lng: -149.5485806), kind: .break)]
        )

        // Redact the annotations in each RouteStep for snapshot assertion.
        // TODO: Revamp this test once an annotations parsing strategy is chosen
        let final = routes.map { route in
            var route = route
            let newSteps = route.steps.map { step in
                var step = step
                step.annotations = nil
                return step
            }
            route.steps = newSteps
            return route
        }

        assertSnapshot(of: final, as: .dump)
    }

    @MainActor
    func testCustomRouteProvider() async throws {
        let expectation = expectation(description: "The custom route provider should be called once")
        let mockSession = MockURLSession()
        let mockCustomRouteProvider = MockCustomRouteProvider(routes: [mockRoute], expectation: expectation)

        let core = FerrostarCore(
            customRouteProvider: mockCustomRouteProvider,
            locationProvider: SimulatedLocationProvider(),
            navigationControllerConfig: .init(
                waypointAdvance: .waypointWithinRange(100.0),
                stepAdvanceCondition: stepAdvanceManual(),
                arrivalStepAdvanceCondition: stepAdvanceManual(),
                routeDeviationTracking: .none,
                snappedLocationCourseFiltering: .raw
            ),
            networkSession: mockSession
        )

        // Tests that the core is able to call the custom route provider
        let routes = try await core.getRoutes(
            initialLocation: UserLocation(
                coordinates: GeographicCoordinate(lat: 60.5347155, lng: -149.543469),
                horizontalAccuracy: 0,
                courseOverGround: nil,
                timestamp: Date(),
                speed: nil
            ),
            waypoints: [Waypoint(coordinate: GeographicCoordinate(lat: 60.5349908, lng: -149.5485806), kind: .break)]
        )
        assertSnapshot(of: routes, as: .dump)

        await fulfillment(of: [expectation], timeout: 1.0)
    }

    func testCustomRouteDeviationHandler() async throws {
        let routeDeviationCallbackExp =
            expectation(description: "The delegate should receive a callback that the user has deviated from the route")
        routeDeviationCallbackExp.expectedFulfillmentCount = 1

        let loadedAltRoutesExp =
            expectation(description: "The delegate should receive a callback when alternative routes are loaded")
        loadedAltRoutesExp.expectedFulfillmentCount = 1

        let locationProvider = SimulatedLocationProvider()

        let mockSession = MockURLSession()
        mockSession.registerMock(
            forMethod: "POST",
            andURL: valhallaEndpointUrl,
            withData: Data(),
            andResponse: successfulJSONResponse
        )

        let core = FerrostarCore(
            routeAdapter: mockPOSTRouteAdapter,
            locationProvider: locationProvider,
            navigationControllerConfig: .init(
                waypointAdvance: .waypointWithinRange(100.0),
                stepAdvanceCondition: stepAdvanceManual(),
                arrivalStepAdvanceCondition: stepAdvanceManual(),
                routeDeviationTracking: .none,
                snappedLocationCourseFiltering: .raw
            ),
            networkSession: mockSession
        )

        class CoreDelegate: FerrostarCoreDelegate {
            private let routeDeviationCallbackExp: XCTestExpectation
            private let loadedAltRoutesExp: XCTestExpectation

            init(routeDeviationCallbackExp: XCTestExpectation, loadedAltRoutesExp: XCTestExpectation) {
                self.routeDeviationCallbackExp = routeDeviationCallbackExp
                self.loadedAltRoutesExp = loadedAltRoutesExp
            }

            func core(_: FerrostarCore, didStartWith _: FerrostarCoreFFI.Route) {}

            func core(
                _: FerrostarCore,
                correctiveActionForDeviation deviation: DeviationKind,
                remainingWaypoints waypoints: [Waypoint]
            ) -> CorrectiveAction {
                if case let .completelyOffRoute(deviationFromRouteLine: meters) = deviation {
                    XCTAssertEqual(meters, 42)
                } else {
                    XCTFail("Expected completelyOffRoute deviation")
                }
                routeDeviationCallbackExp.fulfill()
                return .getNewRoutes(waypoints: waypoints)
            }

            func core(_ core: FerrostarCore, loadedAlternateRoutes routes: [Route]) {
                XCTAssert(core.state?
                    .isCalculatingNewRoute == true,
                    "Expected to be calculating new route") // We are still calculating until this method completes
                XCTAssert(!routes.isEmpty, "Expected to receive at least one route")
                loadedAltRoutesExp.fulfill()
            }
        }

        let delegate = CoreDelegate(
            routeDeviationCallbackExp: routeDeviationCallbackExp,
            loadedAltRoutesExp: loadedAltRoutesExp
        )
        core.delegate = delegate

        let routes = try await core.getRoutes(
            initialLocation: UserLocation(
                coordinates: GeographicCoordinate(lat: 60.5347155, lng: -149.543469),
                horizontalAccuracy: 0,
                courseOverGround: nil,
                timestamp: Date(),
                speed: nil
            ),
            waypoints: [Waypoint(coordinate: GeographicCoordinate(lat: 60.5349908, lng: -149.5485806), kind: .break)]
        )

        locationProvider.lastLocation = CLLocation(latitude: 0, longitude: 0).userLocation
        let config = SwiftNavigationControllerConfig(
            waypointAdvance: .waypointWithinRange(100.0),
            stepAdvanceCondition: stepAdvanceDistanceEntryAndExit(
                distanceToEndOfStep: 10,
                distanceAfterEndOfStep: 2,
                minimumHorizontalAccuracy: 32
            ),
            arrivalStepAdvanceCondition: stepAdvanceDistanceToEndOfStep(distance: 10, minimumHorizontalAccuracy: 32),
            routeDeviationTracking: .custom(detector: { _, _ in
                // Pretend that the user is always off route
                .deviation(kind: .completelyOffRoute(deviationFromRouteLine: 42))
            }),
            snappedLocationCourseFiltering: .raw
        )

        try core.startNavigation(route: XCTUnwrap(routes.first), config: config)

        await fulfillment(of: [routeDeviationCallbackExp], timeout: 1.0)
        await fulfillment(of: [loadedAltRoutesExp], timeout: 1.0)

        // At this point, there is a brief window where the delegate call loading alternate routes has completed,
        // but the state is still updating. This is a quick hack to fix the tests
        // in the absence of something more reliable.
        try? await Task.sleep(nanoseconds: NSEC_PER_SEC / 10)

        XCTAssert(core.state?.isCalculatingNewRoute == false, "Expected to no longer be calculating a new route")
    }

    @MainActor
    func testManualAdvancePublishesDeviationWithoutRequestingCorrection() async throws {
        final class DeviationDelegate: FerrostarCoreDelegate {
            var corrections = 0

            func core(_: FerrostarCore, didStartWith _: Route) {}

            func core(
                _: FerrostarCore,
                correctiveActionForDeviation _: DeviationKind,
                remainingWaypoints _: [Waypoint]
            ) -> CorrectiveAction {
                corrections += 1
                return .doNothing
            }

            func core(_: FerrostarCore, loadedAlternateRoutes _: [Route]) {}
        }

        // State updates are queued on main, so enqueue a barrier after each input.
        func waitForStateUpdate() async {
            await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
                DispatchQueue.main.async { continuation.resume() }
            }
        }

        let geometry = [0.0, 0.001, 0.002, 0.003].map { GeographicCoordinate(lat: 0, lng: $0) }
        let steps = zip(geometry, geometry.dropFirst()).map { segment in
            var step = mockRoute.steps[0]
            step.geometry = [segment.0, segment.1]
            step.distance = 111
            return step
        }
        let route = Route(
            geometry: geometry,
            bbox: BoundingBox(sw: geometry[0], ne: geometry[3]),
            distance: 333,
            waypoints: [geometry[0], geometry[3]].map { Waypoint(coordinate: $0, kind: .break) },
            steps: steps
        )
        let firstFix = UserLocation(
            coordinates: GeographicCoordinate(lat: 0, lng: 0.0005),
            horizontalAccuracy: 5,
            courseOverGround: nil,
            timestamp: Date(),
            speed: nil
        )
        let locationProvider = SimulatedLocationProvider()
        let core = FerrostarCore(
            routeAdapter: mockGETRouteAdapter,
            locationProvider: locationProvider,
            navigationControllerConfig: .init(
                waypointAdvance: .waypointWithinRange(100.0),
                stepAdvanceCondition: stepAdvanceManual(),
                arrivalStepAdvanceCondition: stepAdvanceManual(),
                routeDeviationTracking: .staticThreshold(
                    minimumHorizontalAccuracy: 20,
                    maxAcceptableDeviation: 30
                ),
                snappedLocationCourseFiltering: .raw
            ),
            networkSession: MockURLSession()
        )
        let delegate = DeviationDelegate()
        core.delegate = delegate
        defer { core.stopNavigation() }

        try core.startNavigation(route: route)
        locationProvider.lastLocation = firstFix
        await waitForStateUpdate()
        XCTAssertEqual(core.state?.currentDeviation, .noDeviation)

        for step in steps.dropFirst() {
            core.advanceToNextStep()
            await waitForStateUpdate()
            XCTAssertEqual(core.state?.currentStep, step)
            guard case .deviation(kind: .completelyOffRoute(_))? = core.state?.currentDeviation else {
                return XCTFail("Expected deviation relative to the new step")
            }
            XCTAssertEqual(delegate.corrections, 0)
        }

        // A real update at the same coordinate can still request correction.
        var secondFix = firstFix
        secondFix.timestamp = firstFix.timestamp.addingTimeInterval(1)
        locationProvider.lastLocation = secondFix
        await waitForStateUpdate()
        XCTAssertEqual(delegate.corrections, 1)
    }

    /// NOTE: This test mirrors the iOS code sample in guide/src/session-recording.md.
    /// If the recording API surface changes here, update the guide accordingly and
    /// re-run `mdbook build` from `guide/`.
    @MainActor
    func testRecordingCapturesNavigationEvents() throws {
        let config = SwiftNavigationControllerConfig(
            waypointAdvance: .waypointWithinRange(100.0),
            stepAdvanceCondition: stepAdvanceManual(),
            arrivalStepAdvanceCondition: stepAdvanceManual(),
            routeDeviationTracking: .none,
            snappedLocationCourseFiltering: .raw
        )
        let recorder = NavigationRecorder(route: mockRoute, config: config.ffiValue)

        let locationProvider = SimulatedLocationProvider()
        locationProvider.lastLocation = try UserLocation(
            coordinates: XCTUnwrap(mockGeom.first),
            horizontalAccuracy: 5,
            courseOverGround: nil,
            timestamp: Date(),
            speed: nil
        )

        let core = FerrostarCore(
            routeAdapter: mockGETRouteAdapter,
            locationProvider: locationProvider,
            navigationControllerConfig: config,
            networkSession: MockURLSession(),
            configureSessionBuilder: { $0.withRecorder(recorder) }
        )

        try core.startNavigation(route: mockRoute)

        // Push a subsequent location update so the recorder captures more than
        // just the initial state.
        locationProvider.lastLocation = try UserLocation(
            coordinates: XCTUnwrap(mockGeom.last),
            horizontalAccuracy: 5,
            courseOverGround: nil,
            timestamp: Date(),
            speed: nil
        )

        let json = try recorder.getRecordingJson()
        XCTAssertFalse(json.isEmpty)
        XCTAssertTrue(json.contains("\"events\""), "Recording JSON should contain an events array")
        XCTAssertFalse(recorder.getEvents().isEmpty, "Recorder should have captured at least one event")
    }

    /// The core must be able to start a session before the first location fix arrives,
    /// falling back to the route origin rather than refusing to navigate.
    @MainActor
    func testStartNavigationWithoutLocationFixStartsFromRouteOrigin() throws {
        let locationProvider = SimulatedLocationProvider()
        XCTAssertNil(locationProvider.lastLocation, "Precondition: the provider has no fix yet")

        let core = FerrostarCore(
            routeAdapter: mockGETRouteAdapter,
            locationProvider: locationProvider,
            navigationControllerConfig: manualAdvanceConfig,
            networkSession: MockURLSession()
        )

        try core.startNavigation(route: mockRoute)

        try assertCoordinate(core.state?.preferredUserLocation?.coordinates, isCloseTo: XCTUnwrap(mockGeom.first))
    }

    /// A caller-supplied location always wins over the route origin fallback.
    @MainActor
    func testStartNavigationPrefersSuppliedLocationOverRouteOrigin() throws {
        let locationProvider = SimulatedLocationProvider()
        let core = FerrostarCore(
            routeAdapter: mockGETRouteAdapter,
            locationProvider: locationProvider,
            navigationControllerConfig: manualAdvanceConfig,
            networkSession: MockURLSession()
        )

        let supplied = try UserLocation(
            coordinates: XCTUnwrap(mockGeom.last),
            horizontalAccuracy: 5,
            courseOverGround: nil,
            timestamp: Date(),
            speed: nil
        )
        try core.startNavigation(route: mockRoute, userLocation: supplied)

        try assertCoordinate(core.state?.preferredUserLocation?.coordinates, isCloseTo: XCTUnwrap(mockGeom.last))
    }

    /// A route with no geometry offers no origin to fall back to,
    /// so it must be rejected rather than silently starting a session we cannot track.
    @MainActor
    func testStartNavigationWithEmptyRouteGeometryThrows() throws {
        let locationProvider = SimulatedLocationProvider()
        let core = FerrostarCore(
            routeAdapter: mockGETRouteAdapter,
            locationProvider: locationProvider,
            navigationControllerConfig: manualAdvanceConfig,
            networkSession: MockURLSession()
        )

        let emptyRoute = Route(
            geometry: [],
            bbox: BoundingBox(sw: GeographicCoordinate(lat: 0, lng: 0), ne: GeographicCoordinate(lat: 0, lng: 0)),
            distance: 0,
            waypoints: [],
            steps: []
        )
        XCTAssertThrowsError(try core.startNavigation(route: emptyRoute)) { error in
            XCTAssertEqual(error as? FerrostarCoreError, .emptyRouteGeometry)
        }
        XCTAssertNil(core.state, "A rejected route must not leave a partially started session behind")
    }

    /// Asserts that `actual` is within ~0.1mm of `expected`.
    ///
    /// Coordinates that come back from the core have been snapped to the route line,
    /// so exact `Double` equality is not guaranteed even for a point already on the line.
    private func assertCoordinate(
        _ actual: GeographicCoordinate?,
        isCloseTo expected: GeographicCoordinate,
        file: StaticString = #filePath,
        line: UInt = #line
    ) throws {
        let actual = try XCTUnwrap(actual, "Expected a user location in the trip state", file: file, line: line)
        XCTAssertEqual(actual.lat, expected.lat, accuracy: 1e-9, file: file, line: line)
        XCTAssertEqual(actual.lng, expected.lng, accuracy: 1e-9, file: file, line: line)
    }

    @MainActor
    func testStoppingNavigationDiscardsQueuedWidgetUpdates() async throws {
        let locationProvider = try SimulatedLocationProvider(location: UserLocation(
            coordinates: XCTUnwrap(mockGeom.first),
            horizontalAccuracy: 5,
            courseOverGround: nil,
            timestamp: Date(),
            speed: nil
        ))
        let widgetProvider = MockWidgetProvider()
        let widgetTerminated = expectation(description: "The widget should be terminated")
        widgetProvider.onTerminate = {
            widgetTerminated.fulfill()
        }
        let core = FerrostarCore(
            routeAdapter: mockGETRouteAdapter,
            locationProvider: locationProvider,
            navigationControllerConfig: .init(
                waypointAdvance: .waypointWithinRange(100.0),
                stepAdvanceCondition: stepAdvanceManual(),
                arrivalStepAdvanceCondition: stepAdvanceManual(),
                routeDeviationTracking: .none,
                snappedLocationCourseFiltering: .raw
            ),
            networkSession: MockURLSession(),
            widgetProvider: widgetProvider
        )

        try core.startNavigation(route: mockRoute)
        core.stopNavigation()

        await fulfillment(of: [widgetTerminated], timeout: 1.0)
        XCTAssertEqual(widgetProvider.updateCount, 0)
        XCTAssertEqual(widgetProvider.terminateCount, 1)
    }

    // TODO: Various location services failure modes (need special mocks to simulate these)

    // TODO: Test that state changes are picked up by the core when the user's location changes
}
