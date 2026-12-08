package com.stadiamaps.ferrostar.core

import androidx.annotation.VisibleForTesting
import com.stadiamaps.ferrostar.core.http.HttpClientProvider
import com.stadiamaps.ferrostar.core.location.NavigationLocationProviding
import com.stadiamaps.ferrostar.core.location.toAndroidLocation
import com.stadiamaps.ferrostar.core.location.toUserLocation
import com.stadiamaps.ferrostar.core.service.ForegroundServiceManager
import java.time.Instant
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.job
import kotlinx.coroutines.launch
import uniffi.ferrostar.GeographicCoordinate
import uniffi.ferrostar.NavState
import uniffi.ferrostar.NavigationControllerConfig
import uniffi.ferrostar.NavigationSession
import uniffi.ferrostar.Route
import uniffi.ferrostar.RouteAdapter
import uniffi.ferrostar.RouteDeviation
import uniffi.ferrostar.TripState
import uniffi.ferrostar.UserLocation
import uniffi.ferrostar.Uuid
import uniffi.ferrostar.Waypoint
import uniffi.ferrostar.WellKnownRouteProvider

/** Represents the complete state of the navigation session provided by FerrostarCore-RS. */
data class NavigationState(
    /** The raw trip state from the core. */
    val tripState: TripState = TripState.Idle(null),
    val routeGeometry: List<GeographicCoordinate> = emptyList(),
    /** Indicates when the core is calculating a new route (ex: due to the user being off route). */
    val isCalculatingNewRoute: Boolean = false,
) {
  companion object
}

fun NavigationState.isNavigating(): Boolean =
    when (tripState) {
      is TripState.Complete,
      is TripState.Idle -> false

      is TripState.Navigating -> true
    }

/**
 * This is the entrypoint for end users of Ferrostar on Android, and is responsible for "driving"
 * the navigation with location updates and other events.
 *
 * The usual flow is for callers to configure an instance of the core reuse the instance for as long
 * as it makes sense (necessarily somewhat app-specific). You can first call [getRoutes] to fetch a
 * list of possible routes asynchronously. After selecting a suitable route (either interactively by
 * the user or programmatically), call [startNavigation] to start a session.
 *
 * NOTE: It is the responsibility of the caller to ensure that the location manager is authorized to
 * access the user's location.
 */
class FerrostarCore(
    val routeProvider: RouteProvider,
    val httpClient: HttpClientProvider,
    val locationProvider: NavigationLocationProviding,
    val foregroundServiceManager: ForegroundServiceManager? = null,
    navigationControllerConfig: NavigationControllerConfig,
    val sessionBuilder: FerrostarSessionBuilder =
        FerrostarSessionBuilder(navigationControllerConfig),
) {
  companion object {
    private const val TAG = "FerrostarCore"
  }

  /**
   * The minimum duration to wait before initiating another route recalculation.
   *
   * This matters in the case that a user is off route, the framework calculates a new route, and
   * the user is determined to still be off the new route. This adds a minimum delay (default 5
   * seconds).
   */
  var minimumTimeBeforeRecalculation: Duration = 5.seconds

  /**
   * The minimum distance (in meters) the user must move before performing another route
   * recalculation.
   *
   * This ensures that, while the user remains off the route, we don't keep triggering useless
   * recalculations.
   */
  var minimumMovementBeforeRecalculation = 50.0

  /**
   * Controls what happens when the user deviates from the route.
   *
   * The default behavior (when this property is `null`) is to fetch new routes automatically. These
   * will be passed to the [alternativeRouteProcessor] or, if none is specified, navigation will
   * automatically proceed according to the first route.
   */
  var deviationHandler: RouteDeviationHandler? = null

  /**
   * Handles alternative routes as they are loaded.
   *
   * The default behavior (when this property is `null`) is to automatically reroute the user when
   * an alternative route arrives due to the user being off course. In all other cases, no action
   * will be taken unless an [AlternativeRouteProcessor] is provided.
   */
  var alternativeRouteProcessor: AlternativeRouteProcessor? = null

  /**
   * Handles spoken instructions as they are triggered throughout navigation.
   *
   * The default behavior (when this property is `null`) is to do nothing. The bundled
   * [AndroidTtsObserver] can be easily configured though for an implementation with sensible
   * defaults. You will probably want to set the locale to match that of your directions.
   *
   * Note that [FerrostarCore] ensures that observers will not see the same instruction twice in the
   * course of a navigation session (that is, the period from [startNavigation] to
   * [stopNavigation]).
   */
  var spokenInstructionObserver: SpokenInstructionObserver? = null

  // Maintains a set of utterance IDs which have been seen previously.
  // This helps us maintain the guarantee that the observer won't see the same one twice.
  private val _queuedUtteranceIds: MutableSet<Uuid> = mutableSetOf()

  var isCalculatingNewRoute: Boolean = false
    private set

  private val _scope = CoroutineScope(Dispatchers.IO)
  private var _locationJob: Job? = null

  private var _navigationSession: NavigationSession? = null
  private val _navState: MutableStateFlow<NavState?> = MutableStateFlow(null)
  private var _state: MutableStateFlow<NavigationState> = MutableStateFlow(NavigationState())
  private var _routeRequestInFlight = false
  // The last timestamp at which we triggered a recalculation,
  // measured via System.nanoTime().
  private var _lastAutomaticRecalculation: Long? = null
  private var _lastLocation: UserLocation? = null

  // The last location from which we triggered a recalculation
  private var _lastRecalculationLocation: UserLocation? = null

  private var _config: NavigationControllerConfig = navigationControllerConfig

  /**
   * The current state of the navigation session. This can be used in a custom ViewModel or
   * elsewhere. If using the default behavior, use the DefaultNavigationViewModel by injection or as
   * provided by startNavigation().
   */
  var state: StateFlow<NavigationState> = _state.asStateFlow()

  constructor(
      wellKnownRouteProvider: WellKnownRouteProvider,
      httpClient: HttpClientProvider,
      locationProvider: NavigationLocationProviding,
      navigationControllerConfig: NavigationControllerConfig,
      foregroundServiceManager: ForegroundServiceManager? = null,
  ) : this(
      RouteProvider.RouteAdapter(RouteAdapter.fromWellKnownRouteProvider(wellKnownRouteProvider)),
      httpClient,
      locationProvider,
      foregroundServiceManager,
      navigationControllerConfig,
  )

  constructor(
      routeAdapter: RouteAdapter,
      httpClient: HttpClientProvider,
      locationProvider: NavigationLocationProviding,
      navigationControllerConfig: NavigationControllerConfig,
      foregroundServiceManager: ForegroundServiceManager? = null,
  ) : this(
      RouteProvider.RouteAdapter(routeAdapter),
      httpClient,
      locationProvider,
      foregroundServiceManager,
      navigationControllerConfig,
  )

  constructor(
      customRouteProvider: CustomRouteProvider,
      httpClient: HttpClientProvider,
      locationProvider: NavigationLocationProviding,
      navigationControllerConfig: NavigationControllerConfig,
      foregroundServiceManager: ForegroundServiceManager? = null,
  ) : this(
      RouteProvider.CustomProvider(customRouteProvider),
      httpClient,
      locationProvider,
      foregroundServiceManager,
      navigationControllerConfig,
  )

  suspend fun getRoutes(initialLocation: UserLocation, waypoints: List<Waypoint>): List<Route> =
      try {
        _routeRequestInFlight = true

        when (routeProvider) {
          is RouteProvider.CustomProvider ->
              routeProvider.provider.getRoutes(initialLocation, waypoints)

          is RouteProvider.RouteAdapter -> {
            val routeRequest = routeProvider.adapter.generateRequest(initialLocation, waypoints)

            val res = httpClient.call(routeRequest)
            val bodyBytes = res.bodyBytes()
            if (!res.isSuccessful) {
              throw InvalidStatusCodeException(res.code)
            } else if (bodyBytes == null) {
              throw NoResponseBodyException()
            }

            routeProvider.adapter.parseResponse(bodyBytes)
          }
        }
      } finally {
        _routeRequestInFlight = false
      }

  /**
   * Starts a navigation session with the given parameters (erasing any previous state).
   *
   * Once you have a location fix and a desired route, invoke this method. It will automatically
   * subscribe to location provider updates. Returns a view model which is tied to the navigation
   * session. You can observe this in either your own or one of the provided navigation compose
   * views.
   *
   * WARNING: If you want to reuse the existing view model, ex: when getting a new route after going
   * off course, use [replaceRoute] instead! Otherwise, you will miss out on updates as the old view
   * model is "orphaned"!
   *
   * If no location update has been observed yet, the session starts from the first coordinate of
   * the route rather than waiting for a fix.
   *
   * @param route the route to navigate.
   * @param config change the configuration in the core before staring navigation. This was
   *   originally provided on init, but you can set a new value for future sessions.
   */
  @Synchronized
  fun startNavigation(route: Route, config: NavigationControllerConfig? = null) {
    stopNavigation()

    // Start the foreground notification service
    foregroundServiceManager?.startService(this::stopNavigation)

    // Apply the new config if provided, otherwise use the original.
    _config = config ?: _config

    val navigationSession = sessionBuilder.build(route, config)
    _navigationSession = navigationSession

    val startingLocation =
        _lastLocation ?: UserLocation(route.geometry.first(), 0.0, null, Instant.now(), null)

    val initialNavState = navigationSession.getInitialState(startingLocation)
    val newState = NavigationState(tripState = initialNavState.tripState, route.geometry, false)
    handleStateUpdate(initialNavState, startingLocation)

    _navState.value = initialNavState
    _state.value = newState

    _locationJob = _scope.launch {
      locationProvider.locationUpdates().collect { location ->
        onLocationUpdated(location.toUserLocation(), coroutineContext.job)
      }
    }
  }

  /**
   * Resumes a previously started navigation session from the last known state.
   *
   * Important! This feature is experimental and may exhibit unexpected behavior. Please report any
   * issues you encounter to help us improve it.
   *
   * If no location update has been observed yet, the session resumes from the first coordinate of
   * the cached route rather than waiting for a fix.
   *
   * @throws NoCachedSession if there is no cached session to resume from. In this case, any current
   *   navigation session is stopped, and the foreground service is not running.
   */
  @Synchronized
  fun resumeNavigation() {
    // Stop the current session before we load the snapshot.
    // Its location updates run on another thread and write to the same cache.
    stopNavigation()

    // Build the session before starting the service.
    // If this throws, no service is left running.
    val (navigationSession, route, navState) = sessionBuilder.buildResumedSession()

    // Start the foreground notification service
    foregroundServiceManager?.startService(this::stopNavigation)

    _navigationSession = navigationSession

    val startingLocation =
        _lastLocation ?: UserLocation(route.geometry.first(), 0.0, null, Instant.now(), null)

    val newState = NavigationState(tripState = navState.tripState, route.geometry, false)
    handleStateUpdate(navState, startingLocation)

    _navState.value = navState
    _state.value = newState

    _locationJob = _scope.launch {
      locationProvider.locationUpdates().collect { location ->
        onLocationUpdated(location.toUserLocation(), coroutineContext.job)
      }
    }
  }

  /**
   * Replace the currently running route with a new one.
   *
   * This allows you to reuse the existing view model. Do not call this method unless you are
   * already navigating.
   *
   * @param route the route to navigate.
   * @param config change the configuration in the core before staring navigation. This was
   *   originally provided on init, but you can set a new value for future sessions.
   */
  @Synchronized
  fun replaceRoute(route: Route, config: NavigationControllerConfig? = null) {
    // Apply the new config if provided, otherwise use the original.
    _config = config ?: _config

    val navigationSession = sessionBuilder.build(route, config)
    _navigationSession = navigationSession

    val startingLocation =
        _lastLocation ?: UserLocation(route.geometry.first(), 0.0, null, Instant.now(), null)

    _queuedUtteranceIds.clear()
    spokenInstructionObserver?.stopAndClearQueue()

    val newState = navigationSession.getInitialState(startingLocation)

    handleStateUpdate(newState, startingLocation)

    _navState.update { newState }
    _state.update { NavigationState(tripState = newState.tripState, route.geometry, false) }
  }

  @Synchronized
  fun advanceToNextStep() {
    val session = _navigationSession
    val location = _lastLocation

    if (session != null && location != null) {
      _navState.value?.let {
        val newState = session.advanceToNextStep(state = it)
        handleStateUpdate(newState, location, isManualAdvance = true)

        _navState.update { newState }
        _state.update { currentState ->
          NavigationState(
              tripState = newState.tripState,
              currentState.routeGeometry,
              isCalculatingNewRoute,
          )
        }
      }
    }
  }

  @Synchronized
  fun stopNavigation() {
    foregroundServiceManager?.stopService()
    _locationJob?.cancel()
    _locationJob = null
    _navigationSession?.destroy()
    _navigationSession = null
    _navState.value = null
    _state.value = NavigationState()
    _queuedUtteranceIds.clear()
    spokenInstructionObserver?.stopAndClearQueue()
    _lastRecalculationLocation = null
  }

  /**
   * Internal method to react to state updates.
   *
   * This is where reactions are triggered in response to a state change (ex: initiating
   * recalculation as the user goes off route).
   */
  private fun handleStateUpdate(
      newState: NavState,
      location: UserLocation,
      isManualAdvance: Boolean = false,
  ) {
    val tripState = newState.tripState
    if (tripState is TripState.Navigating) {
      val deviation = tripState.deviation
      // A manual skip republishes the cached fix against the new step.
      // Wait for a location update before acting on its deviation.
      if (!isManualAdvance && deviation is RouteDeviation.Deviation) {
        if (
            !_routeRequestInFlight && // We can't have a request in flight already
                hasWaitedMinimumRecalculationDelay(
                    _lastAutomaticRecalculation,
                    minimumTimeBeforeRecalculation,
                ) &&
                hasUserMovedSignificantlySinceLastRecalc(location)
        ) {
          val action =
              deviationHandler?.correctiveActionForDeviation(
                  this,
                  deviation.kind,
                  tripState.remainingWaypoints,
              ) ?: CorrectiveAction.GetNewRoutes(tripState.remainingWaypoints)
          when (action) {
            is CorrectiveAction.DoNothing -> {
              // Do nothing
            }

            is CorrectiveAction.GetNewRoutes -> {
              isCalculatingNewRoute = true
              _lastRecalculationLocation = location
              _scope.launch {
                try {
                  val routes = getRoutes(location, action.waypoints)
                  val config = _config
                  val processor = alternativeRouteProcessor
                  val state = _state.value
                  // Make sure we are still navigating and the new route is still relevant
                  if (
                      state.tripState is TripState.Navigating &&
                          state.tripState.deviation is RouteDeviation.Deviation
                  ) {
                    if (processor != null) {
                      processor.loadedAlternativeRoutes(this@FerrostarCore, routes)
                    } else if (routes.isNotEmpty()) {
                      // Default behavior when there is no user-defined behavior:
                      // accept the first route, as this is what most users want when they go off
                      // route.
                      replaceRoute(routes.first(), config)
                    }
                  }
                } catch (e: Throwable) {
                  android.util.Log.e(TAG, "Failed to recalculate route: $e")
                } finally {
                  _lastAutomaticRecalculation = System.nanoTime()
                  isCalculatingNewRoute = false
                }
              }
            }
          }
        }
      }

      if (tripState.spokenInstruction != null) {
        if (!_queuedUtteranceIds.contains(tripState.spokenInstruction.utteranceId)) {
          _queuedUtteranceIds.add(tripState.spokenInstruction.utteranceId)
          spokenInstructionObserver?.onSpokenInstructionTrigger(tripState.spokenInstruction)
        }
      }
    }

    // Update the notification manager (this propagates the state to the notification)
    foregroundServiceManager?.onNavigationStateUpdated(_state.value)
  }

  /**
   * Has the user moved enough since the time we recalculated the route?
   *
   * This predicate avoids rapid recomputation when the route is unlikely to change.
   */
  private fun hasUserMovedSignificantlySinceLastRecalc(location: UserLocation): Boolean {
    return _lastRecalculationLocation?.let {
      it.toAndroidLocation().distanceTo(location.toAndroidLocation()) >
          minimumMovementBeforeRecalculation
    } ?: true // Default to true if no prior automatic recalculation
  }

  @Synchronized
  private fun onLocationUpdated(location: UserLocation, job: Job) {
    // A cancelled collector may have been waiting for the monitor while a new session started.
    if (!job.isActive) return

    _lastLocation = location
    val session = _navigationSession

    if (session != null) {
      _navState.value?.let {
        val newState = session.updateUserLocation(location = location, state = it)
        handleStateUpdate(newState, location)

        _navState.update { newState }
        _state.update { currentState ->
          NavigationState(
              tripState = newState.tripState,
              currentState.routeGeometry,
              isCalculatingNewRoute,
          )
        }
      }
    }
  }
}

/**
 * Has enough time elapsed since the last automatic recalculation?
 *
 * This ensures a minimum cool down before fetching a new route.
 */
@VisibleForTesting
internal fun hasWaitedMinimumRecalculationDelay(
    lastAutomaticRecalculation: Long?,
    minimumCooldown: Duration,
): Boolean {
  return lastAutomaticRecalculation?.let {
    System.nanoTime() - it > minimumCooldown.inWholeNanoseconds
  } ?: true // Default to true if no prior automatic recalculation
}
