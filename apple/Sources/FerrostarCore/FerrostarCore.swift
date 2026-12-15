import CoreLocation
import FerrostarCoreFFI
import Foundation

enum FerrostarCoreError: Error, Equatable {
    /// The user has disabled location services for this app.
    case locationServicesDisabled
    /// The route has no geometry, so there is nothing to navigate
    /// and no origin to fall back to when the user location is unknown.
    case emptyRouteGeometry
    /// The route request from the route adapter has an invalid URL.
    ///
    /// This should never be encountered by end users of the library, and indicates a programming error
    /// in the route adapter.
    case invalidRequestUrl
    /// Invalid (non-2xx) HTTP status
    case httpStatusCode(Int)
    /// A resumable cached session was not found. Enable navigation session caching.
    case noCachedSession
}

/// Corrective action to take when the user deviates from the route.
public enum CorrectiveAction {
    /// Don't do anything.
    ///
    /// Note that this is most commonly paired with no route deviation tracking as a formality.
    /// Think twice before using this as a mechanism for implementing your own logic outside of the provided framework,
    /// as doing so will mean you miss out on state updates around alternate route calculation.
    case doNothing
    /// Tells the core to fetch new routes from the route adapter.
    ///
    /// Once they are available, the delegate will be notified of the new routes.
    case getNewRoutes(waypoints: [Waypoint])
}

/// Receives events from ``FerrostarCore``.
///
/// This is the central point responsible for relaying updates back to the application.
public protocol FerrostarCoreDelegate: AnyObject {
    /// Called when navigation is started on a specific route.
    func core(_ core: FerrostarCore, didStartWith route: Route)

    /// Called when the core detects that the user has deviated from the route.
    ///
    /// This hook enables app developers to take the most appropriate corrective action.
    func core(
        _ core: FerrostarCore,
        correctiveActionForDeviation deviation: DeviationKind,
        remainingWaypoints waypoints: [Waypoint]
    ) -> CorrectiveAction

    /// Called when the core has loaded alternate routes.
    ///
    /// The developer may decide whether or not to act on this information given the current trip state.
    /// This is currently used for recalculation when the user diverges from the route, but can be extended for other
    /// uses in the future.
    /// Note that the `isCalculatingNewRoute` property of ``NavigationState`` will be true until this method returns.
    /// Delegates may thus rely on this state introspection to decide what action to take given alternate routes.
    func core(_ core: FerrostarCore, loadedAlternateRoutes routes: [Route])
}

/// This is the entrypoint for end users of Ferrostar on iOS, and is responsible
/// for "driving" the navigation with location updates and other events.
///
/// The usual flow is for callers to configure an instance of the core, set a ``delegate``,
/// and reuse the instance for as long as it makes sense (necessarily somewhat app-specific).
/// You can first call ``getRoutes(initialLocation:waypoints:)``
/// to fetch a list of possible routes asynchronously. After selecting a suitable route (either interactively by the
/// user, or programmatically), call ``startNavigation(route:config:)`` to start a session.
///
/// NOTE: it is the responsibility of the caller to ensure that the location provider is authorized to get
/// live user location with high precision.
// TODO: See about making FerrostarCore its own actor; then we can verify that we've published things back on the main actor. Need to see if this is possible with obj-c interop. See https://github.com/apple/swift-evolution/blob/main/proposals/0306-actors.md#actor-interoperability-with-objective-c
@objc public class FerrostarCore: NSObject {
    /// The delegate which will receive Ferrostar core events.
    public weak var delegate: FerrostarCoreDelegate?

    /// The spoken instruction observer; responsible for text-to-speech announcements.
    public let spokenInstructionObserver: SpokenInstructionObserver

    /// The minimum time to wait before initiating another route recalculation.
    ///
    /// This matters in the case that a user is off route, the framework calculates a new route,
    /// and the user is determined to still be off the new route.
    /// This adds a minimum delay (default 5 seconds).
    public var minimumTimeBeforeRecalculation: TimeInterval = 5

    /// The minimum distance (in meters) the user must move before performing another route recalculation.
    ///
    /// This ensures that, while the user remains off the route, we don't keep triggering useless recalculations.
    public var minimumMovementBeforeRecalculation = CLLocationDistance(50)

    /// The observable state of the model (for easy binding in SwiftUI views).
    @Published private var coreNavState: NavState?
    @Published public private(set) var state: NavigationState?
    @Published public private(set) var route: Route?

    public let annotation: (any AnnotationPublishing)?
    public let widgetProvider: WidgetProviding?

    private let networkSession: URLRequestLoading
    private let routeProvider: RouteProvider
    private let locationProvider: LocationProviding

    private let sessionBuilder: FerrostarSessionBuilder
    private var navigationSession: NavigationSession?
    /// State updates are delivered asynchronously on the main queue.
    /// This token prevents an update or reroute result from an earlier session
    /// from reviving navigation after that session has stopped.
    private var navigationSessionID = UUID()

    private var routeRequestInFlight = false
    private var lastAutomaticRecalculation: Date?
    private var lastLocation: UserLocation?
    // The last location from which we triggered a recalculation
    private var lastRecalculationLocation: UserLocation?
    private var recalculationTask: Task<Void, Never>?
    private var queuedUtteranceIDs: Set<UUID> = Set()

    public init(
        routeProvider: RouteProvider,
        locationProvider: LocationProviding,
        sessionBuilder: FerrostarSessionBuilder,
        networkSession: URLRequestLoading,
        annotation: (any AnnotationPublishing)? = nil,
        spokenInstructionObserver: SpokenInstructionObserver =
            .initAVSpeechSynthesizer(), // Set up the a standard Apple AV Speech Synth.
        widgetProvider: WidgetProviding? = nil
    ) {
        self.routeProvider = routeProvider
        self.locationProvider = locationProvider
        self.networkSession = networkSession
        self.annotation = annotation
        self.spokenInstructionObserver = spokenInstructionObserver
        self.widgetProvider = widgetProvider

        self.sessionBuilder = sessionBuilder

        super.init()

        // Location provider setup
        locationProvider.delegate = self

        // Annotation publisher setup
        self.annotation?.configure($state)
    }

    /// Initializes a core instance with the given parameters.
    ///
    /// This designated initializer is the most flexible, but the convenience ones may be easier to use.
    /// for common configurations.
    ///
    /// - Parameters:
    ///   - routeProvider: The route provider is responsible for fetching routes from a server or locally.
    ///   - locationProvider: The location provider is responsible for tracking the user's location for navigation trip
    /// updates.
    ///   - navigationControllerConfig: Configure the behavior of the navigation controller.
    ///   - networkSession: The network session to run route fetches on. A custom ``RouteProvider`` may not use this.
    ///   - annotation: An implementation of the annotation publisher that transforms custom annotation JSON into
    /// published values of defined swift types.
    ///   - configureSessionBuilder: Optional hook to attach observers (e.g. a `NavigationRecorder`, caching, or custom
    /// observers) to the session builder before it is installed.
    /// See ``FerrostarSessionBuilder``.
    public convenience init(
        routeProvider: RouteProvider,
        locationProvider: LocationProviding,
        navigationControllerConfig: SwiftNavigationControllerConfig,
        networkSession: URLRequestLoading,
        annotation: (any AnnotationPublishing)? = nil,
        spokenInstructionObserver: SpokenInstructionObserver =
            .initAVSpeechSynthesizer(), // Set up the a standard Apple AV Speech Synth.
        widgetProvider: WidgetProviding? = nil,
        configureSessionBuilder: ((FerrostarSessionBuilder) -> FerrostarSessionBuilder)? = nil
    ) {
        let baseBuilder = FerrostarSessionBuilder(config: navigationControllerConfig)
        let sessionBuilder = configureSessionBuilder?(baseBuilder) ?? baseBuilder

        self.init(
            routeProvider: routeProvider,
            locationProvider: locationProvider,
            sessionBuilder: sessionBuilder,
            networkSession: networkSession,
            annotation: annotation,
            spokenInstructionObserver: spokenInstructionObserver,
            widgetProvider: widgetProvider
        )
    }

    /// Initializes a core instance for a well-known API accessed over HTTP.
    /// This convenience initializer provides easy access for any built-in route provider.
    ///
    /// - Parameters
    ///   - routingEngine: The configuration for a well-known routing engine.
    ///   - navigationControllerConfig: Configuration of the navigation session.
    ///   - options: A dictionary of options to include in the request. The Valhalla request generator sets several
    /// automatically (like `format`), but this lets you add arbitrary options so you can access the full API.
    ///   - networkSession: The network session to use. Don't set this unless you need to replace the networking stack
    /// (ex: for testing).
    ///   - annotation: An implementation of the annotation publisher that transforms custom annotation JSON into
    /// published values of defined swift types.
    public convenience init(
        wellKnownRouteProvider: WellKnownRouteProvider,
        locationProvider: LocationProviding,
        navigationControllerConfig: SwiftNavigationControllerConfig,
        networkSession: URLRequestLoading = URLSession.shared,
        annotation: (any AnnotationPublishing)? = nil,
        spokenInstructionObserver: SpokenInstructionObserver =
            .initAVSpeechSynthesizer(),
        widgetProvider: WidgetProviding? = nil,
        configureSessionBuilder: ((FerrostarSessionBuilder) -> FerrostarSessionBuilder)? = nil
    ) throws {
        let adapter = try RouteAdapter.fromWellKnownRouteProvider(
            wellKnownRouteProvider: wellKnownRouteProvider
        )
        self.init(
            routeProvider: .routeAdapter(adapter),
            locationProvider: locationProvider,
            navigationControllerConfig: navigationControllerConfig,
            networkSession: networkSession,
            annotation: annotation,
            spokenInstructionObserver: spokenInstructionObserver,
            widgetProvider: widgetProvider,
            configureSessionBuilder: configureSessionBuilder
        )
    }

    public convenience init(
        routeAdapter: RouteAdapterProtocol,
        locationProvider: LocationProviding,
        navigationControllerConfig: SwiftNavigationControllerConfig,
        networkSession: URLRequestLoading = URLSession.shared,
        annotation: (any AnnotationPublishing)? = nil,
        spokenInstructionObserver: SpokenInstructionObserver =
            .initAVSpeechSynthesizer(),
        widgetProvider: WidgetProviding? = nil,
        configureSessionBuilder: ((FerrostarSessionBuilder) -> FerrostarSessionBuilder)? = nil
    ) {
        self.init(
            routeProvider: .routeAdapter(routeAdapter),
            locationProvider: locationProvider,
            navigationControllerConfig: navigationControllerConfig,
            networkSession: networkSession,
            annotation: annotation,
            spokenInstructionObserver: spokenInstructionObserver,
            widgetProvider: widgetProvider,
            configureSessionBuilder: configureSessionBuilder
        )
    }

    public convenience init(
        customRouteProvider: CustomRouteProvider,
        locationProvider: LocationProviding,
        sessionBuilder: FerrostarSessionBuilder,
        networkSession: URLRequestLoading = URLSession.shared,
        annotation: (any AnnotationPublishing)? = nil,
        spokenInstructionObserver: SpokenInstructionObserver =
            .initAVSpeechSynthesizer(),
        widgetProvider: WidgetProviding? = nil
    ) {
        self.init(
            routeProvider: .customProvider(customRouteProvider),
            locationProvider: locationProvider,
            sessionBuilder: sessionBuilder,
            networkSession: networkSession,
            annotation: annotation,
            spokenInstructionObserver: spokenInstructionObserver,
            widgetProvider: widgetProvider
        )
    }

    public convenience init(
        customRouteProvider: CustomRouteProvider,
        locationProvider: LocationProviding,
        navigationControllerConfig: SwiftNavigationControllerConfig,
        networkSession: URLRequestLoading = URLSession.shared,
        annotation: (any AnnotationPublishing)? = nil,
        spokenInstructionObserver: SpokenInstructionObserver =
            .initAVSpeechSynthesizer(),
        widgetProvider: WidgetProviding? = nil,
        configureSessionBuilder: ((FerrostarSessionBuilder) -> FerrostarSessionBuilder)? = nil
    ) {
        self.init(
            routeProvider: .customProvider(customRouteProvider),
            locationProvider: locationProvider,
            navigationControllerConfig: navigationControllerConfig,
            networkSession: networkSession,
            annotation: annotation,
            spokenInstructionObserver: spokenInstructionObserver,
            widgetProvider: widgetProvider,
            configureSessionBuilder: configureSessionBuilder
        )
    }

    /// Tries to get routes visiting one or more waypoints starting from the initial location.
    ///
    /// Success and failure are communicated via ``delegate`` methods.
    public func getRoutes(initialLocation: UserLocation, waypoints: [Waypoint]) async throws
        -> [Route]
    {
        routeRequestInFlight = true

        defer {
            routeRequestInFlight = false
        }

        switch routeProvider {
        case let .customProvider(provider):
            return try await provider.getRoutes(userLocation: initialLocation, waypoints: waypoints)
        case let .routeAdapter(routeAdapter):
            let routeRequest = try routeAdapter.generateRequest(
                userLocation: initialLocation,
                waypoints: waypoints
            )

            let urlRequest = try routeRequest.urlRequest
            let (data, response) = try await networkSession.loadData(with: urlRequest)

            if let res = response as? HTTPURLResponse, res.statusCode < 200 || res.statusCode >= 300 {
                throw FerrostarCoreError.httpStatusCode(res.statusCode)
            } else {
                return try routeAdapter.parseResponse(response: data)
            }
        }
    }

    /// Starts navigation with the given route. Any previous navigation session is dropped.
    ///
    /// - Parameters:
    ///   - route: The route to navigate.
    ///   - userLocation: The user's location. This should be as close to the users location and the start of the route
    /// as possible. If the location is too stale, the user may be almost immediately flagged as off the route,
    /// triggering a recalculation.
    /// If this parameter is `nil`, the last location will be obtained from the configured location provider
    /// automatically.
    /// If no location is available, the session starts from the first coordinate of the route
    /// rather than waiting for a fix.
    ///   - config: Override the configuration for the navigation session. This was provided on init.
    public func startNavigation(
        route: Route,
        userLocation: UserLocation? = nil,
        config: SwiftNavigationControllerConfig? = nil
    ) throws {
        // Ensure the route is non-empty and we have a valid location fix.
        guard !route.geometry.isEmpty,
              let location = userLocation ?? locationProvider.lastLocation ?? route.geometry.first.map({
                  UserLocation(
                      coordinates: $0,
                      horizontalAccuracy: 0,
                      courseOverGround: nil,
                      timestamp: Date(),
                      speed: nil
                  )
              })
        else {
            throw FerrostarCoreError.emptyRouteGeometry
        }

        // Create the navigation session.
        let navigationSession = sessionBuilder.build(for: route, with: config?.ffiValue)
        navigationSessionID = UUID()
        self.navigationSession = navigationSession

        locationProvider.startUpdating()

        self.route = route

        let navState = navigationSession.getInitialState(location: location)
        coreNavState = navState
        state = NavigationState(
            navState: navState,
            routeGeometry: route.geometry
        )

        update(navState, location: location)
    }

    /// Resumes a previously started navigation session from the last known state.
    ///
    /// **Important! This feature is experimental and may exhibit unexpected behavior. Please
    /// report any issues you encounter to help us improve it.**
    ///
    /// - Parameter userLocation: The user's current location. If this parameter is `nil`, the last location will be
    /// obtained from the configured location provider automatically. If no location is available, the session
    /// resumes from the first coordinate of the cached route rather than waiting for a fix.
    public func resumeNavigation(
        userLocation: UserLocation? = nil
    ) throws {
        let (navigationSession, route, navState) = try sessionBuilder.buildResumedSession()
        guard let location = userLocation ?? locationProvider.lastLocation ?? route.geometry.first.map({
            UserLocation(coordinates: $0, horizontalAccuracy: 0, courseOverGround: nil, timestamp: Date(), speed: nil)
        }) else {
            throw FerrostarCoreError.emptyRouteGeometry
        }

        navigationSessionID = UUID()
        self.navigationSession = navigationSession

        locationProvider.startUpdating()

        self.route = route

        coreNavState = navState
        state = NavigationState(
            navState: navState,
            routeGeometry: route.geometry
        )

        update(navState, location: location)
    }

    public func advanceToNextStep() {
        guard let session = navigationSession, let state = coreNavState, let lastLocation
        else {
            return
        }

        let newState = session.advanceToNextStep(state: state)
        update(newState, location: lastLocation, isManualAdvance: true)
    }

    // TODO: Ability to pause without totally stopping and clearing state

    /// Stops navigation and stops requesting location updates (to save battery).
    public func stopNavigation() {
        navigationSessionID = UUID()
        navigationSession = nil
        recalculationTask?.cancel()
        recalculationTask = nil
        route = nil
        state = nil
        queuedUtteranceIDs.removeAll()
        locationProvider.stopUpdating()
        spokenInstructionObserver.stopAndClearQueue()
        DispatchQueue.main.async {
            self.widgetProvider?.terminate()
        }
        lastRecalculationLocation = nil
    }

    /// Internal state update.
    ///
    /// You should call this rather than setting properties directly
    private func update(_ state: NavState, location: UserLocation, isManualAdvance: Bool = false) {
        let sessionID = navigationSessionID
        DispatchQueue.main.async {
            guard sessionID == self.navigationSessionID else {
                return
            }

            self.coreNavState = state
            self.state?.tripState = state.tripState

            switch state.tripState {
            case .idle(userLocation: _):
                break
            case .navigating(
                currentStepGeometryIndex: _,
                userLocation: _,
                snappedUserLocation: _,
                remainingSteps: _,
                remainingWaypoints: let remainingWaypoints,
                progress: let tripProgress,
                summary: _,
                deviation: let deviation,
                visualInstruction: let visualInstruction,
                spokenInstruction: let spokenInstruction,
                annotationJson: _
            ):
                switch deviation {
                case .noDeviation:
                    // No action
                    break
                case let .deviation(kind: kind):
                    // A manual skip republishes the cached fix against the new step.
                    // Wait for a location update before acting on its deviation.
                    guard !isManualAdvance,
                          !self.routeRequestInFlight, // We can't have a request in flight already
                          // Ensure a minimum cool down before a new route fetch
                          self.lastAutomaticRecalculation?.timeIntervalSinceNow ?? -TimeInterval
                              .greatestFiniteMagnitude < -self
                              .minimumTimeBeforeRecalculation,
                          // Don't recalculate again if the user hasn't moved much
                          self.lastRecalculationLocation?.clLocation
                              .distance(from: location.clLocation) ?? .greatestFiniteMagnitude
                              > self
                              .minimumMovementBeforeRecalculation
                    else {
                        break
                    }

                    switch self.delegate?.core(
                        self,
                        correctiveActionForDeviation: kind,
                        remainingWaypoints: remainingWaypoints
                    ) ?? .getNewRoutes(waypoints: remainingWaypoints) {
                    case .doNothing:
                        break
                    case let .getNewRoutes(waypoints):
                        self.state?.isCalculatingNewRoute = true
                        self.lastRecalculationLocation = location
                        self.recalculationTask = Task {
                            do {
                                let routes = try await self.getRoutes(
                                    initialLocation: location,
                                    waypoints: waypoints
                                )
                                guard !Task.isCancelled,
                                      sessionID == self.navigationSessionID
                                else {
                                    return
                                }

                                // Accepting a reroute replaces the session and skips the cleanup below.
                                self.lastAutomaticRecalculation = Date()

                                if let delegate = self.delegate {
                                    delegate.core(self, loadedAlternateRoutes: routes)
                                } else if let route = routes.first {
                                    // Default behavior when no delegate is assigned:
                                    // accept the first route, as this is what most users want when they go off route.
                                    try self.startNavigation(route: route)
                                }
                            } catch {
                                // Do nothing; this exists to enable us to run what amounts to an "async defer"
                            }

                            await MainActor.run {
                                guard sessionID == self.navigationSessionID else {
                                    return
                                }

                                self.lastAutomaticRecalculation = Date()
                                self.state?.isCalculatingNewRoute = false
                            }
                        }
                    }
                }

                var spokenInstructionToAlert: SpokenInstruction?
                if let spokenInstruction,
                   !self.queuedUtteranceIDs.contains(spokenInstruction.utteranceId)
                {
                    self.queuedUtteranceIDs.insert(spokenInstruction.utteranceId)

                    // Only set the spoken instruction to alert when it's queued here.
                    // Otherwise we'll ignore it.
                    spokenInstructionToAlert = spokenInstruction

                    // This should not happen on the main queue as it can block;
                    // we'll probably remove the need for this eventually
                    // by making FerrostarCore its own actor
                    DispatchQueue.global(qos: .default).async {
                        self.spokenInstructionObserver.spokenInstructionTriggered(spokenInstruction)
                    }
                }

                // Update the dynamic island if it's being used.
                if let visualInstruction {
                    self.widgetProvider?.update(
                        visualInstruction: visualInstruction,
                        spokenInstruction: spokenInstructionToAlert,
                        tripProgress: tripProgress
                    )
                }
            case .complete(userLocation: _, summary: _):
                // End the widget session if the route is completed, regardless of whether stop is called.
                // This avoids a dangling LiveActivity the user must close.
                self.widgetProvider?.terminate()
            }
        }
    }
}

extension FerrostarCore: LocationManagingDelegate {
    public func locationManager(_: LocationProviding, didUpdateLocations locations: [UserLocation]) {
        guard let location = locations.last,
              let navState = coreNavState,
              let newState = navigationSession?.updateUserLocation(
                  location: location, state: navState
              )
        else {
            return
        }

        lastLocation = location

        update(newState, location: location)
    }

    public func locationManager(_: LocationProviding, didUpdateHeading _: Heading) {
        // TODO: Make use of heading in TripState?
        //        state?.heading = newHeading
    }

    public func locationManager(_: LocationProviding, didFailWithError _: Error) {
        // TODO: Decide if/how to propagate this upstream later.
        // For initial releases, we simply assume that the developer has requested the correct permissions
        // and ensure this before attempting to start location updates.
    }
}
