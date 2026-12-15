package com.stadiamaps.ferrostar.core

import android.location.Location
import com.stadiamaps.ferrostar.core.http.OkHttpClientProvider.Companion.toOkHttpClientProvider
import com.stadiamaps.ferrostar.core.location.NavigationLocationProviding
import com.stadiamaps.ferrostar.core.location.SimulatedLocationProvider
import com.stadiamaps.ferrostar.core.service.ForegroundServiceManager
import io.mockk.every
import io.mockk.justRun
import io.mockk.mockk
import io.mockk.slot
import io.mockk.verify
import io.mockk.verifyOrder
import java.time.Instant
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import okhttp3.OkHttpClient
import okhttp3.ResponseBody.Companion.toResponseBody
import okhttp3.mock.MediaTypes
import okhttp3.mock.MockInterceptor
import okhttp3.mock.eq
import okhttp3.mock.get
import okhttp3.mock.post
import okhttp3.mock.respond
import okhttp3.mock.rule
import okhttp3.mock.url
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import uniffi.ferrostar.BoundingBox
import uniffi.ferrostar.CourseFiltering
import uniffi.ferrostar.DeviationCalculationPolicy
import uniffi.ferrostar.DeviationKind
import uniffi.ferrostar.DrivingSide
import uniffi.ferrostar.GeographicCoordinate
import uniffi.ferrostar.ManeuverModifier
import uniffi.ferrostar.ManeuverType
import uniffi.ferrostar.NavigationCache
import uniffi.ferrostar.NavigationCachingConfig
import uniffi.ferrostar.NavigationControllerConfig
import uniffi.ferrostar.NavigationRecorder
import uniffi.ferrostar.Route
import uniffi.ferrostar.RouteAdapter
import uniffi.ferrostar.RouteDeviation
import uniffi.ferrostar.RouteDeviationDetector
import uniffi.ferrostar.RouteDeviationTracking
import uniffi.ferrostar.RouteRequest
import uniffi.ferrostar.RouteRequestGenerator
import uniffi.ferrostar.RouteResponseParser
import uniffi.ferrostar.RouteStep
import uniffi.ferrostar.TripState
import uniffi.ferrostar.UserLocation
import uniffi.ferrostar.VisualInstruction
import uniffi.ferrostar.VisualInstructionContent
import uniffi.ferrostar.Waypoint
import uniffi.ferrostar.WaypointAdvanceMode
import uniffi.ferrostar.WaypointKind
import uniffi.ferrostar.stepAdvanceDistanceFromStep
import uniffi.ferrostar.stepAdvanceDistanceToEndOfStep
import uniffi.ferrostar.stepAdvanceManual

private val valhallaEndpointUrl = "https://api.stadiamaps.com/navigate/v1"

// Simple test to ensure that the extensibility with native code is working.

class MockPostRouteRequestGenerator : RouteRequestGenerator {
  override fun generateRequest(
      userLocation: UserLocation,
      waypoints: List<Waypoint>,
  ): RouteRequest = RouteRequest.HttpPost(valhallaEndpointUrl, mapOf(), byteArrayOf())
}

class MockGetRouteRequestGenerator : RouteRequestGenerator {
  override fun generateRequest(
      userLocation: UserLocation,
      waypoints: List<Waypoint>,
  ): RouteRequest = RouteRequest.HttpGet(valhallaEndpointUrl, mapOf())
}

class MockRouteResponseParser(private val routes: List<Route>) : RouteResponseParser {
  override fun parseResponse(response: ByteArray): List<Route> = routes
}

class MockForegroundNotificationManager : ForegroundServiceManager {
  var startCalled = false

  override fun startService(stopNavigation: () -> Unit) {
    startCalled = true
  }

  var stopCalled = false

  override fun stopService() {
    stopCalled = true
  }

  var onCurrentStateUpdated: ((NavigationState) -> Unit)? = null

  override fun onNavigationStateUpdated(state: NavigationState) {
    onCurrentStateUpdated?.invoke(state)
  }
}

class FerrostarCoreTest {
  private val errorBody =
      """
      {
          "error": "No valid authentication provided."
      }
      """
          .trimIndent()
          .toResponseBody(MediaTypes.MEDIATYPE_JSON)

  // Mocked route
  private val mockGeom =
      listOf(GeographicCoordinate(lat = 0.0, lng = 0.0), GeographicCoordinate(lat = 1.0, lng = 1.0))
  private val instructionContent =
      VisualInstructionContent(
          text = "Sail straight",
          maneuverType = ManeuverType.DEPART,
          maneuverModifier = ManeuverModifier.STRAIGHT,
          roundaboutExitDegrees = null,
          laneInfo = null,
          exitNumbers = emptyList(),
      )
  private val mockRoute =
      Route(
          geometry = mockGeom,
          bbox = BoundingBox(sw = mockGeom.first(), ne = mockGeom.last()),
          distance = 1.0,
          waypoints = mockGeom.map { Waypoint(coordinate = it, kind = WaypointKind.BREAK) },
          steps =
              listOf(
                  RouteStep(
                      geometry = mockGeom,
                      distance = 1.0,
                      roadName = "foo road",
                      exits = listOf(),
                      instruction = "Sail straight",
                      visualInstructions =
                          listOf(
                              VisualInstruction(
                                  primaryContent = instructionContent,
                                  secondaryContent = null,
                                  subContent = null,
                                  triggerDistanceBeforeManeuver = 42.0,
                              ),
                          ),
                      spokenInstructions = listOf(),
                      duration = 0.0,
                      annotations = null,
                      incidents = listOf(),
                      drivingSide = DrivingSide.RIGHT,
                      roundaboutExitNumber = null,
                  ),
              ),
      )

  @Test
  fun test401UnauthorizedRouteResponse() = runTest {
    val interceptor =
        MockInterceptor().apply {
          rule(post, url eq valhallaEndpointUrl) { respond(401, errorBody) }

          rule(get) { respond { throw IllegalStateException("Unexpected GET request") } }
        }

    val core =
        FerrostarCore(
            routeAdapter =
                RouteAdapter(
                    requestGenerator = MockPostRouteRequestGenerator(),
                    responseParser = MockRouteResponseParser(routes = listOf()),
                ),
            httpClient =
                OkHttpClient.Builder().addInterceptor(interceptor).build().toOkHttpClientProvider(),
            locationProvider = SimulatedLocationProvider(),
            foregroundServiceManager = MockForegroundNotificationManager(),
            navigationControllerConfig =
                NavigationControllerConfig(
                    WaypointAdvanceMode.WaypointWithinRange(100.0),
                    stepAdvanceManual(),
                    stepAdvanceManual(),
                    RouteDeviationTracking.None,
                    CourseFiltering.RAW,
                ),
        )

    try {
      // Tests that the core generates a request and attempts to process it, but throws due to the
      // mocked network layer
      core.getRoutes(
          initialLocation =
              UserLocation(
                  coordinates =
                      GeographicCoordinate(
                          60.5347155,
                          -149.543469,
                      ),
                  horizontalAccuracy = 0.0,
                  courseOverGround = null,
                  timestamp = Instant.now(),
                  speed = null,
              ),
          waypoints =
              listOf(
                  Waypoint(
                      coordinate = GeographicCoordinate(60.5349908, -149.5485806),
                      kind = WaypointKind.BREAK,
                  ),
              ),
      )
      fail("Expected the request to fail")
    } catch (e: InvalidStatusCodeException) {
      assertEquals(401, e.statusCode)
    }
  }

  @Test
  fun test200MockRouteResponsePost() = runTest {
    val interceptor =
        MockInterceptor().apply {
          rule(post, url eq valhallaEndpointUrl) { respond(200, "".toResponseBody()) }

          rule(get) { respond { throw IllegalStateException("unexpected GET request") } }
        }

    val core =
        FerrostarCore(
            routeAdapter =
                RouteAdapter(
                    requestGenerator = MockPostRouteRequestGenerator(),
                    responseParser = MockRouteResponseParser(routes = listOf(mockRoute)),
                ),
            httpClient =
                OkHttpClient.Builder().addInterceptor(interceptor).build().toOkHttpClientProvider(),
            locationProvider = SimulatedLocationProvider(),
            foregroundServiceManager = MockForegroundNotificationManager(),
            navigationControllerConfig =
                NavigationControllerConfig(
                    WaypointAdvanceMode.WaypointWithinRange(100.0),
                    stepAdvanceManual(),
                    stepAdvanceManual(),
                    RouteDeviationTracking.None,
                    CourseFiltering.RAW,
                ),
        )
    val routes =
        core.getRoutes(
            initialLocation =
                UserLocation(
                    coordinates =
                        GeographicCoordinate(
                            lat = 60.5347155,
                            lng = -149.543469,
                        ),
                    horizontalAccuracy = 6.0,
                    courseOverGround = null,
                    timestamp = Instant.now(),
                    speed = null,
                ),
            waypoints =
                listOf(
                    Waypoint(
                        coordinate = GeographicCoordinate(lat = 60.5349908, lng = -149.5485806),
                        kind = WaypointKind.BREAK,
                    ),
                ),
        )

    assertEquals(listOf(mockRoute), routes)
  }

  @Test
  fun test200MockRouteResponseGet() = runTest {
    val interceptor =
        MockInterceptor().apply {
          rule(get, url eq valhallaEndpointUrl) { respond(200, "".toResponseBody()) }

          rule(post) { respond { throw IllegalStateException("unexpected POST request") } }
        }

    val core =
        FerrostarCore(
            routeAdapter =
                RouteAdapter(
                    requestGenerator = MockGetRouteRequestGenerator(),
                    responseParser = MockRouteResponseParser(routes = listOf(mockRoute)),
                ),
            httpClient =
                OkHttpClient.Builder().addInterceptor(interceptor).build().toOkHttpClientProvider(),
            locationProvider = SimulatedLocationProvider(),
            foregroundServiceManager = MockForegroundNotificationManager(),
            navigationControllerConfig =
                NavigationControllerConfig(
                    WaypointAdvanceMode.WaypointWithinRange(100.0),
                    stepAdvanceManual(),
                    stepAdvanceManual(),
                    RouteDeviationTracking.None,
                    CourseFiltering.RAW,
                ),
        )
    val routes =
        core.getRoutes(
            initialLocation =
                UserLocation(
                    coordinates =
                        GeographicCoordinate(
                            lat = 60.5347155,
                            lng = -149.543469,
                        ),
                    horizontalAccuracy = 6.0,
                    courseOverGround = null,
                    timestamp = Instant.now(),
                    speed = null,
                ),
            waypoints =
                listOf(
                    Waypoint(
                        coordinate = GeographicCoordinate(lat = 60.5349908, lng = -149.5485806),
                        kind = WaypointKind.BREAK,
                    ),
                ),
        )

    assertEquals(listOf(mockRoute), routes)
  }

  @Test
  fun testCustomRouteProvider() = runTest {
    val interceptor =
        MockInterceptor().apply {
          rule(post) { respond { throw IllegalStateException("Unexpected network call") } }
        }

    val routeProvider =
        object : CustomRouteProvider {
          var wasCalled = false

          override suspend fun getRoutes(
              userLocation: UserLocation,
              waypoints: List<Waypoint>,
          ): List<Route> {
            wasCalled = true
            return listOf(mockRoute)
          }
        }

    val core =
        FerrostarCore(
            customRouteProvider = routeProvider,
            httpClient =
                OkHttpClient.Builder().addInterceptor(interceptor).build().toOkHttpClientProvider(),
            locationProvider = SimulatedLocationProvider(),
            foregroundServiceManager = MockForegroundNotificationManager(),
            navigationControllerConfig =
                NavigationControllerConfig(
                    WaypointAdvanceMode.WaypointWithinRange(100.0),
                    stepAdvanceManual(),
                    stepAdvanceManual(),
                    RouteDeviationTracking.None,
                    CourseFiltering.RAW,
                ),
        )
    val routes =
        core.getRoutes(
            initialLocation =
                UserLocation(
                    coordinates =
                        GeographicCoordinate(
                            lat = 60.5347155,
                            lng = -149.543469,
                        ),
                    horizontalAccuracy = 6.0,
                    courseOverGround = null,
                    timestamp = Instant.now(),
                    speed = null,
                ),
            waypoints =
                listOf(
                    Waypoint(
                        coordinate = GeographicCoordinate(lat = 60.5349908, lng = -149.5485806),
                        kind = WaypointKind.BREAK,
                    ),
                ),
        )

    assertEquals(listOf(mockRoute), routes)
    assert(routeProvider.wasCalled)
  }

  @Test
  fun testCustomRouteDeviationHandler() = runTest {
    val interceptor =
        MockInterceptor().apply {
          rule(post, url eq valhallaEndpointUrl) { respond(200, "".toResponseBody()) }

          rule(post, url eq valhallaEndpointUrl) { respond(200, "".toResponseBody()) }
        }

    val foregroundServiceManager = MockForegroundNotificationManager()

    class DeviationHandler : RouteDeviationHandler {
      var called = false

      override fun correctiveActionForDeviation(
          core: FerrostarCore,
          deviation: DeviationKind,
          remainingWaypoints: List<Waypoint>,
      ): CorrectiveAction {
        called = true
        assertEquals(DeviationKind.CompletelyOffRoute(42.0), deviation)
        return CorrectiveAction.GetNewRoutes(remainingWaypoints)
      }
    }

    class RouteProcessor : AlternativeRouteProcessor {
      var called = false

      override fun loadedAlternativeRoutes(core: FerrostarCore, routes: List<Route>) {
        called = true
        assert(core.isCalculatingNewRoute) // We are still calculating until this method completes
        assert(routes.isNotEmpty())
      }
    }

    val locationProvider = SimulatedLocationProvider()
    val core =
        FerrostarCore(
            routeAdapter =
                RouteAdapter(
                    requestGenerator = MockPostRouteRequestGenerator(),
                    responseParser = MockRouteResponseParser(routes = listOf(mockRoute)),
                ),
            httpClient =
                OkHttpClient.Builder().addInterceptor(interceptor).build().toOkHttpClientProvider(),
            locationProvider = locationProvider,
            foregroundServiceManager = foregroundServiceManager,
            navigationControllerConfig =
                NavigationControllerConfig(
                    WaypointAdvanceMode.WaypointWithinRange(100.0),
                    stepAdvanceManual(),
                    stepAdvanceManual(),
                    RouteDeviationTracking.None,
                    CourseFiltering.RAW,
                ),
        )

    val deviationHandler = DeviationHandler()
    core.deviationHandler = deviationHandler

    val processor = RouteProcessor()
    core.alternativeRouteProcessor = processor

    val routes =
        core.getRoutes(
            initialLocation =
                UserLocation(
                    coordinates =
                        GeographicCoordinate(
                            lat = 60.5347155,
                            lng = -149.543469,
                        ),
                    horizontalAccuracy = 6.0,
                    courseOverGround = null,
                    timestamp = Instant.now(),
                    speed = null,
                ),
            waypoints =
                listOf(
                    Waypoint(
                        coordinate = GeographicCoordinate(lat = 60.5349908, lng = -149.5485806),
                        kind = WaypointKind.BREAK,
                    ),
                ),
        )

    core.startNavigation(
        routes.first(),
        NavigationControllerConfig(
            WaypointAdvanceMode.WaypointWithinRange(100.0),
            stepAdvanceDistanceFromStep(
                distance = 16u,
                minimumHorizontalAccuracy = 32u,
                calculationPolicy = DeviationCalculationPolicy.ALWAYS,
            ),
            stepAdvanceDistanceToEndOfStep(16u, 32u),
            routeDeviationTracking =
                RouteDeviationTracking.Custom(
                    detector =
                        object : RouteDeviationDetector {
                          override fun checkRouteDeviation(
                              route: Route,
                              tripState: TripState,
                          ): RouteDeviation {
                            return RouteDeviation.Deviation(DeviationKind.CompletelyOffRoute(42.0))
                          }
                        },
                ),
            CourseFiltering.RAW,
        ),
    )

    assert(foregroundServiceManager.startCalled)
    assert(deviationHandler.called)

    // TODO: Figure out how to test this properly with Kotlin coroutines + JUnit in the way.
    // Spent several hours fighting it trying to get something half as good as XCTestExpectation,
    // but was ultimately unsuccessful. I verified this works fine in a debugger and real app,
    // but the test scope is different.
    //        assert(processor.called)
  }

  @Test
  fun manualAdvancePublishesDeviationWithoutRequestingCorrection() = runBlocking {
    val geometry = listOf(0.0, 0.001, 0.002, 0.003).map { GeographicCoordinate(0.0, it) }
    val steps =
        geometry.zipWithNext { start, end ->
          mockRoute.steps.single().copy(geometry = listOf(start, end), distance = 111.0)
        }
    val route =
        mockRoute.copy(
            geometry = geometry,
            bbox = BoundingBox(sw = geometry.first(), ne = geometry.last()),
            distance = 333.0,
            waypoints = listOf(geometry.first(), geometry.last()).map {
              Waypoint(coordinate = it, kind = WaypointKind.BREAK)
            },
            steps = steps,
        )
    val fixes = MutableSharedFlow<Location>(replay = 1)
    val locationProvider =
        object : NavigationLocationProviding {
          override suspend fun lastLocation(): Location? = null

          override fun locationUpdates(intervalMillis: Long) = fixes
        }
    val core =
        FerrostarCore(
            routeAdapter =
                RouteAdapter(MockGetRouteRequestGenerator(), MockRouteResponseParser(listOf(route))),
            httpClient = OkHttpClient.Builder().build().toOkHttpClientProvider(),
            locationProvider = locationProvider,
            navigationControllerConfig =
                NavigationControllerConfig(
                    WaypointAdvanceMode.WaypointWithinRange(100.0),
                    stepAdvanceManual(),
                    stepAdvanceManual(),
                    RouteDeviationTracking.StaticThreshold(20u, 30.0),
                    CourseFiltering.RAW,
                ),
        )
    val corrections = AtomicInteger()
    core.deviationHandler = RouteDeviationHandler { _, _, _ ->
      corrections.incrementAndGet()
      CorrectiveAction.DoNothing
    }

    val initialCoordinate = GeographicCoordinate(0.0, 0.0005)
    fun locationFix(timeMillis: Long) =
        Location("test").apply {
          latitude = initialCoordinate.lat
          longitude = initialCoordinate.lng
          accuracy = 5.0f
          time = timeMillis
        }

    suspend fun deliverFix(timeMillis: Long): TripState.Navigating {
      fixes.emit(locationFix(timeMillis))
      val state =
          withTimeout(5_000) {
            core.state.first {
              val fix = (it.tripState as? TripState.Navigating)?.userLocation
              fix != null &&
                  fix.coordinates == initialCoordinate &&
                  fix.timestamp == Instant.ofEpochMilli(timeMillis)
            }
          }
      return state.tripState as TripState.Navigating
    }

    core.startNavigation(route)
    try {
      val timeMillis = System.currentTimeMillis()
      assertEquals(RouteDeviation.NoDeviation, deliverFix(timeMillis).deviation)
      for (step in steps.drop(1)) {
        core.advanceToNextStep()
        val trip = core.state.value.tripState as TripState.Navigating
        assertEquals(step, trip.remainingSteps.first())
        assertTrue(
            (trip.deviation as? RouteDeviation.Deviation)?.kind is DeviationKind.CompletelyOffRoute
        )
        assertEquals(0, corrections.get())
      }

      // A real update at the same coordinate can still request correction.
      deliverFix(timeMillis + 1_000)
      assertEquals(1, corrections.get())
    } finally {
      core.stopNavigation()
    }
  }

  // NOTE: This test mirrors the Kotlin code sample in guide/src/session-recording.md.
  // If the recording API surface changes here, update the guide accordingly and
  // re-run `mdbook build` from `guide/`.
  @Test
  fun recordingCapturesNavigationEvents() = runTest {
    val config =
        NavigationControllerConfig(
            WaypointAdvanceMode.WaypointWithinRange(100.0),
            stepAdvanceManual(),
            stepAdvanceManual(),
            RouteDeviationTracking.None,
            CourseFiltering.RAW,
        )
    val recorder = NavigationRecorder(mockRoute, config)

    val interceptor =
        MockInterceptor().apply {
          rule(post) { respond { throw IllegalStateException("Unexpected network call") } }
        }

    val core =
        FerrostarCore(
            routeAdapter =
                RouteAdapter(
                    requestGenerator = MockPostRouteRequestGenerator(),
                    responseParser = MockRouteResponseParser(routes = listOf(mockRoute)),
                ),
            httpClient =
                OkHttpClient.Builder().addInterceptor(interceptor).build().toOkHttpClientProvider(),
            locationProvider = SimulatedLocationProvider(),
            foregroundServiceManager = MockForegroundNotificationManager(),
            navigationControllerConfig = config,
        )

    core.sessionBuilder.withRecorder(recorder)

    core.startNavigation(mockRoute, config)

    val json = recorder.getRecordingJson()
    assert(json.isNotEmpty())
    assert(json.contains("\"events\""))
    assert(recorder.getEvents().isNotEmpty())
  }

  private val resumeTestConfig =
      NavigationControllerConfig(
          WaypointAdvanceMode.WaypointWithinRange(100.0),
          stepAdvanceManual(),
          stepAdvanceManual(),
          RouteDeviationTracking.None,
          CourseFiltering.RAW,
      )

  /** Make a core that keeps its navigation snapshots in [cache]. */
  private fun makeCachingCore(
      cache: NavigationCache,
      foregroundServiceManager: ForegroundServiceManager,
  ): FerrostarCore {
    val interceptor =
        MockInterceptor().apply {
          rule(post) { respond { throw IllegalStateException("Unexpected network call") } }
        }

    val core =
        FerrostarCore(
            routeAdapter =
                RouteAdapter(
                    requestGenerator = MockPostRouteRequestGenerator(),
                    responseParser = MockRouteResponseParser(routes = listOf(mockRoute)),
                ),
            httpClient =
                OkHttpClient.Builder().addInterceptor(interceptor).build().toOkHttpClientProvider(),
            locationProvider = SimulatedLocationProvider(),
            foregroundServiceManager = foregroundServiceManager,
            navigationControllerConfig = resumeTestConfig,
        )
    core.sessionBuilder.withCaching(
        NavigationCachingConfig(cacheIntervalSeconds = 5, maxAgeSeconds = 60 * 60),
        cache,
    )
    return core
  }

  @Test
  fun resumeNavigationWithoutSnapshotDoesNotStartForegroundService() {
    val cache = mockk<NavigationCache>(relaxUnitFun = true) { every { load() } returns null }
    val foregroundServiceManager = mockk<ForegroundServiceManager>(relaxed = true)
    val core = makeCachingCore(cache, foregroundServiceManager)

    assertFalse(core.sessionBuilder.canResume)
    assertThrows(NoCachedSession::class.java) { core.resumeNavigation() }

    verify(exactly = 0) { foregroundServiceManager.startService(any()) }
    verify(exactly = 0) { cache.delete() }
    assertFalse(core.state.value.isNavigating())
  }

  @Test
  fun resumeNavigationAfterProcessRestart() {
    val savedSnapshot = slot<ByteArray>()
    val firstProcessCache =
        mockk<NavigationCache>(relaxUnitFun = true) { justRun { save(capture(savedSnapshot)) } }
    val firstProcess = makeCachingCore(firstProcessCache, mockk(relaxed = true))
    firstProcess.startNavigation(mockRoute, resumeTestConfig)
    firstProcess.stopNavigation()
    assertTrue(savedSnapshot.isCaptured)

    // After the OS kills the app, only the platform store keeps the snapshot.
    // The new core has an empty in-memory record.
    val secondProcessCache =
        mockk<NavigationCache>(relaxUnitFun = true) {
          every { load() } returns savedSnapshot.captured
        }
    val foregroundServiceManager = mockk<ForegroundServiceManager>(relaxed = true)
    val secondProcess = makeCachingCore(secondProcessCache, foregroundServiceManager)

    assertTrue(secondProcess.sessionBuilder.canResume)
    secondProcess.resumeNavigation()

    assertTrue(secondProcess.state.value.isNavigating())
    verifyOrder {
      foregroundServiceManager.stopService()
      secondProcessCache.load()
      foregroundServiceManager.startService(any())
    }
    verify(exactly = 0) { secondProcessCache.delete() }
  }

  @Test
  fun cannotResumeAfterAppDeletesSnapshot() {
    val savedSnapshot = slot<ByteArray>()
    val cache =
        mockk<NavigationCache>(relaxUnitFun = true) { justRun { save(capture(savedSnapshot)) } }
    val core = makeCachingCore(cache, mockk(relaxed = true))
    core.startNavigation(mockRoute, resumeTestConfig)
    core.stopNavigation()

    every { cache.load() } returns savedSnapshot.captured
    assertTrue(core.sessionBuilder.canResume)

    // The app deletes the snapshot, for example when the user declines to resume.
    every { cache.load() } returns null
    assertFalse(core.sessionBuilder.canResume)
  }

  @Test
  fun cannotResumeFromUndecodableSnapshot() {
    // For example, an incompatible version of Ferrostar wrote the record.
    val cache =
        mockk<NavigationCache>(relaxUnitFun = true) {
          every { load() } returns """{"not": "a snapshot"}""".toByteArray()
        }
    val foregroundServiceManager = mockk<ForegroundServiceManager>(relaxed = true)
    val core = makeCachingCore(cache, foregroundServiceManager)

    assertFalse(core.sessionBuilder.canResume)
    verify(exactly = 0) { cache.delete() }

    assertThrows(NoCachedSession::class.java) { core.resumeNavigation() }

    verify(exactly = 1) { cache.delete() }
    verify(exactly = 0) { foregroundServiceManager.startService(any()) }
    assertFalse(core.state.value.isNavigating())
  }
}
