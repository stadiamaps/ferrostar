package com.stadiamaps.ferrostar.composeui.notification

import android.app.Notification
import android.content.Context
import android.graphics.drawable.Icon
import android.os.Build
import androidx.annotation.ColorInt
import androidx.annotation.RequiresApi
import androidx.annotation.StringRes
import androidx.core.app.NotificationCompat
import com.stadiamaps.ferrostar.composeui.R
import com.stadiamaps.ferrostar.core.extensions.estimatedArrivalTime
import com.stadiamaps.ferrostar.core.service.ForegroundNotificationBuilder
import com.stadiamaps.ferrostar.ui.formatters.DateTimeFormatter
import com.stadiamaps.ferrostar.ui.formatters.DistanceFormatter
import com.stadiamaps.ferrostar.ui.formatters.DurationFormatter
import com.stadiamaps.ferrostar.ui.formatters.EstimatedArrivalDateTimeFormatter
import com.stadiamaps.ferrostar.ui.formatters.LocalizedDistanceFormatter
import com.stadiamaps.ferrostar.ui.formatters.LocalizedDurationFormatter
import com.stadiamaps.ferrostar.ui.shared.icons.ManeuverIcon
import kotlin.math.roundToInt
import uniffi.ferrostar.TripState

/**
 * Builds a progress-centric navigation notification on Android 16 and later.
 *
 * The progress tracks distance along the current route. Supply [progressTracker] for a custom
 * position marker and [isCalculatingNewRoute] to show indeterminate progress during rerouting. The
 * host app must declare POST_PROMOTED_NOTIFICATIONS to request a Live Update.
 */
@RequiresApi(Build.VERSION_CODES.BAKLAVA)
class ProgressCentricForegroundNotificationBuilder(
    context: Context,
    private val estimatedArrivalFormatter: DateTimeFormatter = EstimatedArrivalDateTimeFormatter(),
    private val distanceFormatter: DistanceFormatter = LocalizedDistanceFormatter(),
    private val durationFormatter: DurationFormatter = LocalizedDurationFormatter(),
    @ColorInt private val accentColor: Int = context.getColor(R.color.background_color),
    private val progressTracker: Icon? =
        Icon.createWithResource(context, R.drawable.navigation_progress_tracker),
    @StringRes private val preparingTitle: Int = R.string.preparing,
    @StringRes private val arrivalTitle: Int = R.string.arrived_title,
    private val isCalculatingNewRoute: () -> Boolean = { false },
) : ForegroundNotificationBuilder(context) {

  override fun build(tripState: TripState?): Notification {
    val builder =
        Notification.Builder(context, requireNotNull(channelId))
            .setSmallIcon(R.drawable.notification_icon)
            .setColor(accentColor)
            .setCategory(Notification.CATEGORY_NAVIGATION)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            .setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
            .setContentIntent(openPendingIntent)

    when (tripState) {
      is TripState.Navigating -> builder.renderNavigation(tripState)
      is TripState.Complete -> builder.setContentTitle(context.getString(arrivalTitle))
      else -> builder.setContentTitle(context.getString(preparingTitle))
    }
    return builder.build()
  }

  @OptIn(kotlin.time.ExperimentalTime::class)
  private fun Notification.Builder.renderNavigation(state: TripState.Navigating) {
    extras.putBoolean(NotificationCompat.EXTRA_REQUEST_PROMOTED_ONGOING, true)
    val stopAction =
        Notification.Action.Builder(
                null,
                context.getString(R.string.stop_navigation),
                stopPendingIntent,
            )
            .build()
    addAction(stopAction)
    val style = Notification.ProgressStyle()
    if (isCalculatingNewRoute()) {
      setContentTitle(context.getString(R.string.progress_notification_recalculating))
      setStyle(style.setProgressIndeterminate(true))
      return
    }

    val instruction = state.visualInstruction?.primaryContent
    val maneuver = instruction?.maneuverType
    val modifier = instruction?.maneuverModifier
    if (maneuver != null && modifier != null) {
      ManeuverIcon(context, maneuver, modifier).resourceId?.let { icon ->
        val arrow = Icon.createWithResource(context, icon).setTint(accentColor)
        setSmallIcon(icon).setLargeIcon(arrow)
      }
    }

    val progress = state.progress
    val duration = durationFormatter.format(progress.durationRemaining)
    val title =
        instruction?.text?.takeIf { it.isNotBlank() }
            ?: context.getString(R.string.progress_notification_active)
    val summary =
        context.getString(
            R.string.progress_notification_summary,
            estimatedArrivalFormatter.format(progress.estimatedArrivalTime()),
            duration,
            distanceFormatter.format(progress.distanceRemaining),
        )
    setContentTitle(title).setContentText(summary).setShortCriticalText(duration)

    val traveled = state.summary.snappedDistanceTraveled
    val total = traveled + progress.distanceRemaining
    if (total.isFinite() && total > 0 && traveled >= 0 && progress.distanceRemaining >= 0) {
      val segment = Notification.ProgressStyle.Segment(100).setColor(accentColor)
      style
          .setProgressTrackerIcon(progressTracker)
          .setProgressSegments(listOf(segment))
          .setProgress((100 * (traveled / total)).roundToInt())
    } else {
      style.setProgressIndeterminate(true)
    }
    setStyle(style)
  }
}
