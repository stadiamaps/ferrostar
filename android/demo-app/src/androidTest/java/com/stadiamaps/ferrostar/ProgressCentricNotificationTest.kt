package com.stadiamaps.ferrostar

import android.app.Notification
import android.graphics.Color
import android.graphics.drawable.Icon
import androidx.core.app.NotificationCompat
import androidx.test.filters.SdkSuppress
import androidx.test.platform.app.InstrumentationRegistry
import com.stadiamaps.ferrostar.composeui.R as FerrostarR
import com.stadiamaps.ferrostar.composeui.notification.ProgressCentricForegroundNotificationBuilder
import java.time.Instant
import java.util.Date
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.ferrostar.GeographicCoordinate
import uniffi.ferrostar.ManeuverModifier
import uniffi.ferrostar.ManeuverType
import uniffi.ferrostar.RouteDeviation
import uniffi.ferrostar.TripProgress
import uniffi.ferrostar.TripState
import uniffi.ferrostar.TripSummary
import uniffi.ferrostar.UserLocation
import uniffi.ferrostar.VisualInstruction
import uniffi.ferrostar.VisualInstructionContent

@SdkSuppress(minSdkVersion = 36)
class ProgressCentricNotificationTest {
  private val context = InstrumentationRegistry.getInstrumentation().targetContext
  private var recalculating = false
  private val builder =
      ProgressCentricForegroundNotificationBuilder(
              context,
              accentColor = Color.BLUE,
              durationFormatter = { seconds -> "${seconds.toInt() / 60} min" },
              progressTracker =
                  Icon.createWithResource(context, FerrostarR.drawable.notification_icon),
              isCalculatingNewRoute = { recalculating },
          )
          .apply { channelId = "ferrostar_navigation" }
  private val location =
      UserLocation(GeographicCoordinate(48.2, 16.37), 0.0, null, Instant.now(), null)
  private val navigating =
      TripState.Navigating(
          currentStepGeometryIndex = null,
          userLocation = location,
          snappedUserLocation = location,
          remainingSteps = emptyList(),
          remainingWaypoints = emptyList(),
          progress =
              TripProgress(
                  distanceToNextManeuver = 100.0,
                  distanceRemaining = 2400.0,
                  durationRemaining = 480.0,
                  durationToNextManeuver = 20.0,
              ),
          summary = TripSummary(3800.0, 3600.0, Date(), null),
          deviation = RouteDeviation.NoDeviation,
          visualInstruction =
              VisualInstruction(
                  primaryContent =
                      VisualInstructionContent(
                          text = "Turn right onto Main Street",
                          maneuverType = ManeuverType.TURN,
                          maneuverModifier = ManeuverModifier.RIGHT,
                          roundaboutExitDegrees = null,
                          laneInfo = null,
                          exitNumbers = emptyList(),
                      ),
                  secondaryContent = null,
                  subContent = null,
                  triggerDistanceBeforeManeuver = 100.0,
              ),
          spokenInstruction = null,
          annotationJson = null,
      )

  @Test
  fun activeRouteShowsProgressAndManeuver() {
    val active = builder.build(navigating)
    assertEquals(
        Notification.ProgressStyle::class.java.name,
        active.extras.getString(Notification.EXTRA_TEMPLATE),
    )
    val style =
        Notification.Builder.recoverBuilder(context, active).style as Notification.ProgressStyle
    assertEquals(FerrostarR.drawable.notification_icon, style.progressTrackerIcon?.resId)
    assertEquals(60, active.extras.getInt(Notification.EXTRA_PROGRESS))
    assertEquals(
        navigating.visualInstruction!!.primaryContent.text,
        active.extras.getString(Notification.EXTRA_TITLE),
    )
    assertEquals(Color.BLUE, active.color)
    assertEquals(builder.openPendingIntent, active.contentIntent)
    assertEquals(builder.stopPendingIntent, active.actions.single().actionIntent)
    assertEquals(active.smallIcon.resId, active.getLargeIcon().resId)
    val replacement =
        navigating.copy(
            visualInstruction = null,
            summary = navigating.summary.copy(snappedDistanceTraveled = 0.0),
        )
    val rerouted = builder.build(replacement)
    assertEquals(0, rerouted.extras.getInt(Notification.EXTRA_PROGRESS))
    assertEquals(
        context.getString(FerrostarR.string.progress_notification_active),
        rerouted.extras.getString(Notification.EXTRA_TITLE),
    )
    assertNotEquals(active.smallIcon.resId, rerouted.smallIcon.resId)
    assertEquals("8 min", active.shortCriticalText)
    assertTrue(active.extras.getString(Notification.EXTRA_TEXT)!!.contains("8 min"))
    assertTrue(active.extras.getBoolean(NotificationCompat.EXTRA_REQUEST_PROMOTED_ONGOING))
  }

  @Test
  fun defaultConfigurationBuildsActiveNavigationWithoutAppOverrides() {
    val generic =
        ProgressCentricForegroundNotificationBuilder(context).apply {
          channelId = builder.channelId
        }
    val active = generic.build(navigating)
    val style =
        Notification.Builder.recoverBuilder(context, active).style as Notification.ProgressStyle
    assertEquals(FerrostarR.drawable.navigation_progress_tracker, style.progressTrackerIcon?.resId)
    assertEquals(60, style.progress)
    assertEquals(
        navigating.visualInstruction!!.primaryContent.text,
        active.extras.getString(Notification.EXTRA_TITLE),
    )
  }

  @Test
  fun routeWithoutMeasurableDistanceShowsIndeterminateProgress() {
    val state =
        navigating.copy(
            summary = navigating.summary.copy(snappedDistanceTraveled = 0.0),
            progress = navigating.progress.copy(distanceRemaining = 0.0),
        )
    val notification = builder.build(state)
    assertTrue(notification.extras.getBoolean(Notification.EXTRA_PROGRESS_INDETERMINATE))
    assertEquals(builder.stopPendingIntent, notification.actions.single().actionIntent)
  }

  @Test
  fun recalculationAndArrivalClearPreviousGuidance() {
    val preparing = builder.build(null)
    assertEquals(
        context.getString(FerrostarR.string.preparing),
        preparing.extras.getString(Notification.EXTRA_TITLE),
    )
    recalculating = true
    val updating = builder.build(navigating)
    assertEquals(
        context.getString(FerrostarR.string.progress_notification_recalculating),
        updating.extras.getString(Notification.EXTRA_TITLE),
    )
    assertTrue(updating.extras.getBoolean(Notification.EXTRA_PROGRESS_INDETERMINATE))
    recalculating = false
    val arrived = builder.build(TripState.Complete(location, navigating.summary))
    assertEquals(
        context.getString(FerrostarR.string.arrived_title),
        arrived.extras.getString(Notification.EXTRA_TITLE),
    )
    assertNull(arrived.extras.getString(Notification.EXTRA_TEXT))
    assertFalse(arrived.extras.getBoolean(NotificationCompat.EXTRA_REQUEST_PROMOTED_ONGOING))
  }
}
