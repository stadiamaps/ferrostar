//! State and configuration data models.

use super::step_advance::conditions::ManualStepCondition;
use super::step_advance::{SerializableStepAdvanceCondition, StepAdvanceCondition};
use crate::algorithms::distance_between_locations;
use crate::deviation_detection::{RouteDeviation, RouteDeviationTracking};
use crate::models::{RouteStep, SpokenInstruction, UserLocation, VisualInstruction, Waypoint};

#[cfg(feature = "alloc")]
use alloc::vec::Vec;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
#[cfg(feature = "wasm-bindgen")]
use tsify::Tsify;

/// The navigation state.
///
/// This is typically created from an initial trip state
/// and conditions for advancing navigation to the next step.
/// Any internal navigation state is packed in here so that
/// the navigation controller can remain functionally pure.
#[derive(Clone)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct NavState {
    trip_state: TripState,
    // This has to be here because we actually do need to update the internal state that changes throughout navigation.
    step_advance_condition: Arc<dyn StepAdvanceCondition>,
}

impl NavState {
    /// Creates a new navigation state with the provided trip state and step advance condition.
    pub fn new(
        trip_state: TripState,
        step_advance_condition: Arc<dyn StepAdvanceCondition>,
    ) -> Self {
        Self {
            trip_state,
            step_advance_condition,
        }
    }

    /// Creates a new idle navigation state (no trip currently in progress, but still tracking the user's location).
    pub fn idle(user_location: Option<UserLocation>) -> Self {
        Self {
            trip_state: TripState::Idle { user_location },
            step_advance_condition: Arc::new(ManualStepCondition {}), // No op condition.
        }
    }

    /// Creates a navigation state indicating the trip is complete (arrived at the destination but still tracking the user's location).
    ///
    /// The summary is retained as a snapshot (the caller should have this from the last known state).
    pub fn complete(user_location: UserLocation, last_summary: TripSummary) -> Self {
        Self {
            trip_state: TripState::Complete {
                user_location,
                summary: TripSummary {
                    ended_at: Some(Timestamp::now()),
                    ..last_summary
                },
            },
            step_advance_condition: Arc::new(ManualStepCondition {}), // No op condition.
        }
    }

    #[inline]
    pub fn trip_state(&self) -> TripState {
        self.trip_state.clone()
    }

    #[inline]
    pub fn step_advance_condition(&self) -> Arc<dyn StepAdvanceCondition> {
        self.step_advance_condition.clone()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
#[cfg_attr(feature = "wasm-bindgen", derive(Tsify))]
#[cfg_attr(feature = "wasm-bindgen", serde(rename_all = "camelCase"))]
#[cfg_attr(feature = "wasm-bindgen", tsify(into_wasm_abi, from_wasm_abi))]
pub struct SerializableNavState {
    pub(crate) trip_state: TripState,
    // This has to be here because we actually do need to update the internal state that changes throughout navigation.
    pub(crate) step_advance_condition: SerializableStepAdvanceCondition,
}

impl From<SerializableNavState> for NavState {
    fn from(value: SerializableNavState) -> Self {
        Self {
            trip_state: value.trip_state,
            step_advance_condition: value.step_advance_condition.into(),
        }
    }
}

impl From<NavState> for SerializableNavState {
    fn from(value: NavState) -> Self {
        Self {
            trip_state: value.trip_state,
            step_advance_condition: value.step_advance_condition.to_js(),
        }
    }
}

/// High-level state describing progress through a route.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
#[cfg_attr(feature = "wasm-bindgen", derive(Tsify))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "wasm-bindgen", tsify(into_wasm_abi, from_wasm_abi))]
pub struct TripProgress {
    /// The distance to the next maneuver, in meters.
    #[serde(alias = "distance_to_next_maneuver")]
    pub distance_to_next_maneuver: f64,
    /// The total distance remaining in the trip, in meters.
    ///
    /// This is the sum of the distance remaining in the current step and the distance remaining in all subsequent steps.
    #[serde(alias = "distance_remaining")]
    pub distance_remaining: f64,
    /// The total duration remaining in the trip, in seconds.
    #[serde(alias = "duration_remaining")]
    pub duration_remaining: f64,
    /// The estimated duration to the next maneuver, in seconds.
    ///
    /// This is the duration of the current step,
    /// scaled by the fraction of the step distance that is still ahead.
    #[serde(alias = "duration_to_next_maneuver", default)]
    pub duration_to_next_maneuver: f64,
}

/// Information pertaining to the user's full navigation trip. This includes
/// simple stats like total duration and distance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
#[cfg_attr(feature = "wasm-bindgen", derive(Tsify))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "wasm-bindgen", tsify(into_wasm_abi, from_wasm_abi))]
pub struct TripSummary {
    /// The total raw distance traveled in the trip, in meters.
    #[serde(alias = "distance_traveled")]
    pub distance_traveled: f64,
    /// The total snapped distance traveled in the trip, in meters.
    #[serde(alias = "snapped_distance_traveled")]
    pub snapped_distance_traveled: f64,
    /// When the trip was started.
    #[cfg_attr(feature = "wasm-bindgen", tsify(type = "Date"))]
    #[serde(alias = "started_at")]
    pub started_at: Timestamp,
    /// When the trip was completed or canceled.
    #[cfg_attr(feature = "wasm-bindgen", tsify(type = "Date | null"))]
    #[serde(alias = "ended_at")]
    pub ended_at: Option<Timestamp>,
}

impl TripSummary {
    pub(crate) fn update(
        &self,
        previous_location: &UserLocation,
        current_location: &UserLocation,
        previous_snapped_location: &UserLocation,
        current_snapped_location: &UserLocation,
    ) -> Self {
        // Calculate distance increment between the user locations.
        let distance_increment = distance_between_locations(previous_location, current_location);
        let snapped_distance_increment =
            distance_between_locations(previous_snapped_location, current_snapped_location);

        TripSummary {
            distance_traveled: self.distance_traveled + distance_increment,
            snapped_distance_traveled: self.snapped_distance_traveled + snapped_distance_increment,
            started_at: self.started_at,
            ended_at: self.ended_at,
        }
    }
}

/// The state of a navigation session.
///
/// This is produced by [`NavigationController`](super::NavigationController) methods
/// including [`get_initial_state`](super::NavigationController::get_initial_state)
/// and [`update_user_location`](super::NavigationController::update_user_location).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[cfg_attr(feature = "wasm-bindgen", derive(Tsify))]
#[cfg_attr(feature = "wasm-bindgen", tsify(into_wasm_abi, from_wasm_abi))]
#[allow(clippy::large_enum_variant)]
pub enum TripState {
    /// The navigation controller is idle and there is no active trip.
    Idle { user_location: Option<UserLocation> },
    #[serde(rename_all = "camelCase")]
    /// The navigation controller is actively navigating a trip.
    Navigating {
        /// The index of the closest coordinate to the user's snapped location.
        ///
        /// This index is relative to the *current* [`RouteStep`]'s geometry.
        #[serde(alias = "current_step_geometry_index")]
        current_step_geometry_index: Option<u64>,
        /// The user's raw location.
        ///
        /// This is more useful than the snapped location when the user is off route,
        /// or in special situations like pedestrian navigation.
        #[serde(alias = "user_location")]
        user_location: UserLocation,
        /// The user's location as if they were exactly on the route.
        ///
        /// This is derived by snapping the latitude and longitude to the closest point on the route line,
        /// regardless of where they actually are.
        /// This is desirable as it makes the navigation experience better for vehicular navigation,
        /// removing GPS noise as long as the user is deemed to be on the route.
        ///
        /// All other properties from the [`UserLocation`], including speed and course,
        /// are not affected by snapping.
        #[serde(alias = "snapped_user_location")]
        snapped_user_location: UserLocation,
        /// The ordered list of steps that remain in the trip.
        ///
        /// The step at the front of the list is always the current step.
        /// We currently assume that you cannot move backward to a previous step.
        #[serde(alias = "remaining_steps")]
        remaining_steps: Vec<RouteStep>,
        /// Remaining waypoints to visit on the route.
        ///
        /// The waypoint at the front of the list is always the *next* waypoint "goal."
        /// Unlike the current step, there is no value in tracking the "current" waypoint,
        /// as the main use of waypoints is recalculation when the user deviates from the route.
        /// (In most use cases, a route will have only two waypoints, but more complex use cases
        /// may have multiple intervening points that are visited along the route.)
        /// This list is updated as the user advances through the route.
        #[serde(alias = "remaining_waypoints")]
        remaining_waypoints: Vec<Waypoint>,
        /// The trip progress includes information that is useful for showing the
        /// user's progress along the full navigation trip, the route and its components.
        progress: TripProgress,
        /// Information pertaining to the user's full navigation trip. This includes
        /// simple stats like total duration, and distance.
        summary: TripSummary,
        /// The route deviation status: is the user following the route or not?
        deviation: RouteDeviation,
        /// The visual instruction that should be displayed in the user interface.
        #[serde(alias = "visual_instruction")]
        visual_instruction: Option<VisualInstruction>,
        /// The most recent spoken instruction that should be synthesized using TTS.
        ///
        /// Note it is the responsibility of the platform layer to ensure that utterances are not synthesized multiple times. This property simply reports the current spoken instruction.
        #[serde(alias = "spoken_instruction")]
        spoken_instruction: Option<SpokenInstruction>,
        /// Annotation data at the current location.
        /// This is represented as a json formatted byte array to allow for flexible encoding of custom annotations.
        #[serde(alias = "annotation_json")]
        annotation_json: Option<String>,
    },
    /// The navigation controller has reached the end of the trip.
    Complete {
        user_location: UserLocation,
        /// Information pertaining to the user's full navigation trip. This includes
        /// simple stats like total duration, and distance.
        summary: TripSummary,
    },
}

impl TripState {
    pub(crate) fn user_location(&self) -> Option<UserLocation> {
        match self {
            TripState::Navigating { user_location, .. } => Some(*user_location),
            _ => None,
        }
    }

    pub(crate) fn current_step(&self) -> Option<RouteStep> {
        match self {
            TripState::Navigating {
                remaining_steps, ..
            } => remaining_steps.first().cloned(),
            _ => None,
        }
    }

    pub(crate) fn next_step(&self) -> Option<RouteStep> {
        self.get_step(1)
    }

    pub(crate) fn get_step(&self, index: usize) -> Option<RouteStep> {
        match self {
            TripState::Navigating {
                remaining_steps, ..
            } => remaining_steps.get(index).cloned(),
            _ => None,
        }
    }

    pub(crate) fn deviation(&self) -> Option<RouteDeviation> {
        match self {
            TripState::Navigating { deviation, .. } => Some(*deviation),
            _ => None,
        }
    }
}

#[allow(clippy::large_enum_variant)]
pub enum StepAdvanceStatus {
    /// Navigation has advanced, and the information on the next step is embedded.
    Advanced { step: RouteStep },
    /// Navigation has reached the end of the route.
    EndOfRoute,
}

/// Controls filtering/post-processing of user course by the [`NavigationController`].
#[derive(Debug, Copy, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[cfg_attr(feature = "wasm-bindgen", derive(Tsify))]
#[cfg_attr(feature = "wasm-bindgen", tsify(from_wasm_abi))]
pub enum CourseFiltering {
    /// Snap the user's course to the current step's linestring using the next index in the step's geometry.
    ///
    // TODO: We could make this more flexible by allowing the user to specify number of indices to average, etc.
    SnapToRoute,

    /// Use the raw course as reported by the location provider with no processing.
    Raw,
}

/// Controls when a waypoint should be marked as complete.
///
/// While a route may consist of thousands of points, waypoints are special.
/// A simple trip will have only one waypoint: the final destination.
/// A more complex trip may have several intermediate stops.
/// Just as the navigation state keeps track of which steps remain in the route,
/// it also tracks which waypoints are still remaining.
///
/// Tracking waypoints enables Ferrostar to reroute users when they stray off the route line.
/// The waypoint advance mode specifies how the framework decides
/// that a waypoint has been visited (and is removed from the list).
///
/// NOTE: Advancing to the next *step* and advancing to the next *waypoint*
/// are separate processes.
/// This will not normally cause any issues, but keep in mind that
/// manually advancing to the next step does not *necessarily* imply
/// that the waypoint will be marked as complete!
#[derive(Debug, Copy, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[cfg_attr(feature = "wasm-bindgen", derive(Tsify))]
#[cfg_attr(feature = "wasm-bindgen", tsify(from_wasm_abi))]
pub enum WaypointAdvanceMode {
    /// Advance when the waypoint is within a certain range of meters from the user's location.
    ///
    /// This condition is potentially more rigorous, requiring the user to actually visit within
    /// a range of every waypoint regardless of step advance.
    WaypointWithinRange(f64),
    /// Advance when a waypoint is within a certain range of meters of any point on the advancing step.
    ///
    /// This condition considers the step being advanced, not the user's location. As a result,
    /// it can recover when your step advance conditions allow the user to skip forward on the route.
    WaypointAlongAdvancingStep(f64),
}

#[derive(Clone)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct NavigationControllerConfig {
    /// Configures when navigation advances to the next waypoint in the route.
    pub waypoint_advance: WaypointAdvanceMode,
    /// Configures when navigation advances to the next step in the route.
    pub step_advance_condition: Arc<dyn StepAdvanceCondition>,
    /// A special advance condition used for the final 2 route steps (last and arrival).
    ///
    /// This exists because several of our step advance conditions require entry and
    /// exit from a step's geometry. The end of the route/arrival doesn't always accommodate
    /// the expected location updates for the core step advance condition.
    pub arrival_step_advance_condition: Arc<dyn StepAdvanceCondition>,
    /// Configures when the user is deemed to be off course.
    ///
    /// NOTE: This is distinct from the action that is taken.
    /// It is only the determination that the user has deviated from the expected route.
    pub route_deviation_tracking: RouteDeviationTracking,
    /// Configures how the heading component of the snapped location is reported in [`TripState`].
    pub snapped_location_course_filtering: CourseFiltering,
}

#[derive(Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "wasm-bindgen", derive(Tsify))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "wasm-bindgen", tsify(from_wasm_abi))]
pub struct SerializableNavigationControllerConfig {
    /// Configures when navigation advances to the next waypoint in the route.
    #[serde(alias = "waypoint_advance")]
    pub waypoint_advance: WaypointAdvanceMode,
    /// Configures when navigation advances to the next step in the route.
    #[serde(alias = "step_advance_condition")]
    pub step_advance_condition: SerializableStepAdvanceCondition,
    /// A special advance condition used for the final 2 route steps (last and arrival).
    ///
    /// This exists because several of our step advance conditions require entry and
    /// exit from a step's geometry. The end of the route/arrival doesn't always accommodate
    /// the expected location updates for the core step advance condition.
    #[serde(alias = "arrival_step_advance_condition")]
    pub arrival_step_advance_condition: SerializableStepAdvanceCondition,
    /// Configures when the user is deemed to be off course.
    ///
    /// NOTE: This is distinct from the action that is taken.
    /// It is only the determination that the user has deviated from the expected route.
    #[serde(alias = "route_deviation_tracking")]
    pub route_deviation_tracking: RouteDeviationTracking,
    /// Configures how the heading component of the snapped location is reported in [`TripState`].
    #[serde(alias = "snapped_location_course_filtering")]
    pub snapped_location_course_filtering: CourseFiltering,
}

impl From<SerializableNavigationControllerConfig> for NavigationControllerConfig {
    fn from(js_config: SerializableNavigationControllerConfig) -> Self {
        Self {
            waypoint_advance: js_config.waypoint_advance,
            step_advance_condition: js_config.step_advance_condition.into(),
            arrival_step_advance_condition: js_config.arrival_step_advance_condition.into(),
            route_deviation_tracking: js_config.route_deviation_tracking,
            snapped_location_course_filtering: js_config.snapped_location_course_filtering,
        }
    }
}

impl From<NavigationControllerConfig> for SerializableNavigationControllerConfig {
    fn from(config: NavigationControllerConfig) -> Self {
        Self {
            waypoint_advance: config.waypoint_advance,
            step_advance_condition: config.step_advance_condition.to_js(),
            arrival_step_advance_condition: config.arrival_step_advance_condition.to_js(),
            route_deviation_tracking: config.route_deviation_tracking,
            snapped_location_course_filtering: config.snapped_location_course_filtering,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use serde_json::json;

    fn trip_summary_json(started_at: &str, ended_at: Option<&str>) -> serde_json::Value {
        json!({
            "distanceTraveled": 12.5,
            "snappedDistanceTraveled": 12.0,
            "startedAt": started_at,
            "endedAt": ended_at,
        })
    }

    /// Recordings and cached sessions written by older releases must stay readable.
    /// Those releases wrote UTC timestamps with zero, three, six, or nine fractional digits.
    #[rstest]
    #[case::whole_seconds("2024-01-02T03:04:05Z", 1_704_164_645_000)]
    #[case::milliseconds("2024-01-02T03:04:05.120Z", 1_704_164_645_120)]
    #[case::microseconds("2024-01-02T03:04:05.123400Z", 1_704_164_645_123)]
    #[case::nanoseconds("2024-01-02T03:04:05.123456789Z", 1_704_164_645_123)]
    // Not written by Ferrostar, but valid RFC 3339 that other producers may send.
    #[case::numeric_utc_offset("2024-01-02T03:04:05+00:00", 1_704_164_645_000)]
    #[case::non_utc_offset("2024-01-02T05:04:05+02:00", 1_704_164_645_000)]
    fn trip_summary_reads_rfc_3339_timestamps(#[case] input: &str, #[case] expected_millis: i64) {
        let summary: TripSummary =
            serde_json::from_value(trip_summary_json(input, Some(input))).unwrap();

        assert_eq!(summary.started_at.as_millisecond(), expected_millis);
        assert_eq!(
            summary.ended_at.map(Timestamp::as_millisecond),
            Some(expected_millis)
        );
    }

    #[test]
    fn trip_summary_rejects_timestamp_without_offset() {
        let result =
            serde_json::from_value::<TripSummary>(trip_summary_json("2024-01-02T03:04:05", None));

        assert!(result.is_err());
    }

    /// Pins the wire format: RFC 3339 in UTC (`Z`), with only the significant fractional digits.
    #[rstest]
    #[case::whole_seconds(1_704_164_645_000_000_000, "2024-01-02T03:04:05Z")]
    #[case::milliseconds(1_704_164_645_120_000_000, "2024-01-02T03:04:05.12Z")]
    #[case::nanoseconds(1_704_164_645_123_456_789, "2024-01-02T03:04:05.123456789Z")]
    fn trip_summary_writes_rfc_3339_utc_timestamps(#[case] nanos: i128, #[case] expected: &str) {
        let timestamp = Timestamp::from_nanosecond(nanos).unwrap();
        let summary = TripSummary {
            distance_traveled: 12.5,
            snapped_distance_traveled: 12.0,
            started_at: timestamp,
            ended_at: None,
        };

        let value = serde_json::to_value(&summary).unwrap();
        assert_eq!(value, trip_summary_json(expected, None));

        // The written form must read back as the same instant.
        let round_tripped: TripSummary = serde_json::from_value(value).unwrap();
        assert_eq!(round_tripped.started_at, timestamp);
        assert_eq!(round_tripped.ended_at, None);
    }
}
