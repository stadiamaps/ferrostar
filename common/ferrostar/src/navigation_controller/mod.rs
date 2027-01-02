//! The navigation state machine.

pub mod models;
pub mod step_advance;
pub mod waypoint_advance;

#[cfg(test)]
pub(crate) mod test_helpers;

#[cfg(feature = "wasm-bindgen")]
use crate::navigation_controller::models::{
    SerializableNavState, SerializableNavigationControllerConfig,
};
use crate::{
    algorithms::{
        advance_step, apply_snapped_course, closest_segment_index, snap_user_location_to_line,
        trip_progress_at_segment,
    },
    deviation_detection::RouteDeviation,
    models::{Route, RouteStep, UserLocation, Waypoint},
    navigation_controller::{
        models::TripSummary,
        waypoint_advance::{WaypointAdvanceChecker, WaypointAdvanceResult, WaypointCheckEvent},
    },
    navigation_session::{NavigationObserver, NavigationSession, recording::NavigationRecorder},
};
use geo::geometry::LineString;
use jiff::Timestamp;
use models::{NavState, NavigationControllerConfig, StepAdvanceStatus, TripState};
use std::clone::Clone;
use std::ops::ControlFlow;
use std::sync::Arc;
#[cfg(feature = "wasm-bindgen")]
use wasm_bindgen::{JsValue, prelude::wasm_bindgen};

/// Core interface for navigation functionalities.
///
/// This trait defines the essential operations for a navigation state manager.
/// This lets us build additional layers (e.g. event logging)
/// around [`NavigationController`] in a composable manner.
#[cfg_attr(feature = "uniffi", uniffi::export)]
pub trait Navigator: Send + Sync {
    fn route(&self) -> Route;
    fn get_initial_state(&self, location: UserLocation) -> NavState;
    fn advance_to_next_step(&self, state: NavState) -> NavState;
    fn update_user_location(&self, location: UserLocation, state: NavState) -> NavState;
}

/// Creates a new navigation controller for the given route and configuration.
///
/// It returns an Arc-wrapped trait object implementing `Navigator`.
/// If `should_record` is true, it creates a controller with event recording enabled.
#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn create_navigator(
    route: Route,
    config: NavigationControllerConfig,
    should_record: bool,
) -> Arc<dyn Navigator> {
    let observers: Vec<Arc<dyn NavigationObserver>> = if should_record {
        vec![Arc::new(NavigationRecorder::new(
            route.clone(),
            config.clone(),
        ))]
    } else {
        vec![]
    };

    // Creates a normal navigation controller.
    Arc::new(NavigationSession::new(
        Arc::new(NavigationController::new(route, config)),
        observers,
    ))
}

/// Manages the navigation lifecycle through a route,
/// returning an updated state given inputs like user location.
///
/// Notes for implementing a new platform:
/// - A controller is bound to a single route; if you want recalculation, create a new instance.
/// - This is a pure type (no interior mutability), so a core function of your platform code is responsibly managing mutable state.
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct NavigationController {
    route: Route,
    config: NavigationControllerConfig,
}

#[cfg_attr(feature = "uniffi", uniffi::export)]
impl NavigationController {
    #[cfg_attr(feature = "uniffi", uniffi::constructor)]
    /// Create a navigation controller for a route and configuration.
    pub fn new(route: Route, config: NavigationControllerConfig) -> Self {
        Self { route, config }
    }
}

impl Navigator for NavigationController {
    /// The route associated with this controller.
    fn route(&self) -> Route {
        self.route.clone()
    }

    /// Returns initial trip state as if the user had just started the route with no progress.
    fn get_initial_state(&self, location: UserLocation) -> NavState {
        let remaining_steps = self.route.steps.clone();

        let initial_summary = TripSummary {
            distance_traveled: 0.0,
            snapped_distance_traveled: 0.0,
            started_at: Timestamp::now(),
            ended_at: None,
        };

        let Some(current_route_step) = remaining_steps.first() else {
            // Bail early; if we don't have any steps, this is a useless route
            return NavState::complete(location, initial_summary);
        };

        // TODO: We could move this to the Route struct or NavigationController directly to only calculate it once.
        let current_step_linestring = current_route_step.get_linestring();
        let (current_step_geometry_index, snapped_user_location) =
            self.snap_user_to_line(location, &current_step_linestring, None);

        let progress = trip_progress_at_segment(
            &snapped_user_location.into(),
            &current_step_linestring,
            &remaining_steps,
            current_step_geometry_index,
        );

        let visual_instruction = current_route_step
            .get_active_visual_instruction(progress.distance_to_next_maneuver)
            .cloned();
        let spoken_instruction = current_route_step
            .get_current_spoken_instruction(progress.distance_to_next_maneuver)
            .cloned();

        let annotation_json = current_step_geometry_index
            .and_then(|index| current_route_step.get_annotation_at_current_index(index));

        let initial_trip_state = TripState::Navigating {
            current_step_geometry_index,
            user_location: location,
            snapped_user_location,
            remaining_steps,
            // Skip the first waypoint, as it is the current one
            remaining_waypoints: self.route.waypoints.iter().skip(1).cloned().collect(),
            progress,
            summary: initial_summary,
            deviation: RouteDeviation::NoDeviation,
            visual_instruction,
            spoken_instruction,
            annotation_json,
        };

        let deviation = self
            .config
            .route_deviation_tracking
            .check_route_deviation(&self.route, &initial_trip_state);

        let trip_state = if let TripState::Navigating {
            current_step_geometry_index,
            user_location,
            snapped_user_location,
            remaining_steps,
            remaining_waypoints,
            progress,
            summary,
            visual_instruction,
            spoken_instruction,
            annotation_json,
            ..
        } = initial_trip_state
        {
            // If the user starts completely off the route, suppress instructions for the
            // same reason as in `create_intermediate_trip_state`: the snap-derived distance
            // to the next maneuver is geometrically unsound, so any countdown surfaced
            // from it would mislead the user. `OffStepOnRoute` is intentionally not
            // suppressed here — the user is still on the route polyline (just on a future
            // step), and the step-advance flow will reconcile shortly.
            let (visual_instruction, spoken_instruction) = if deviation.is_completely_off_route() {
                (None, None)
            } else {
                (visual_instruction, spoken_instruction)
            };
            TripState::Navigating {
                current_step_geometry_index,
                user_location,
                snapped_user_location,
                remaining_steps,
                remaining_waypoints,
                progress,
                summary,
                deviation, // Use the newly calculated deviation
                visual_instruction,
                spoken_instruction,
                annotation_json,
            }
        } else {
            unreachable!("initial_trip_state should always be Navigating variant")
        };

        let next_advance = Arc::clone(&self.config.step_advance_condition);
        NavState::new(trip_state, next_advance)
    }

    /// Advances navigation to the next step (or finishes the route).
    ///
    /// Depending on the advancement strategy, this may be automatic.
    /// For other cases, it is desirable to advance to the next step manually (ex: walking in an
    /// urban tunnel). We leave this decision to the app developer and provide this as a convenience.
    ///
    /// This method takes the intermediate state (e.g., from `update_user_location`) and advances if necessary,
    /// and does not handle anything like snapping.
    fn advance_to_next_step(&self, state: NavState) -> NavState {
        match state.trip_state() {
            TripState::Navigating {
                user_location,
                ref remaining_steps,
                ref remaining_waypoints,
                deviation,
                summary,
                ..
            } => {
                let update = advance_step(remaining_steps);
                match update {
                    StepAdvanceStatus::Advanced { step: current_step } => {
                        // Trim the remaining waypoints if needed.
                        let waypoints_result = self.get_new_waypoints(
                            &state.trip_state(),
                            WaypointCheckEvent::StepAdvanced(current_step.clone()),
                        );
                        let remaining_waypoints = match waypoints_result {
                            WaypointAdvanceResult::Unchanged => remaining_waypoints.clone(),
                            WaypointAdvanceResult::Changed(new_waypoints) => new_waypoints,
                        };

                        // Apply the updates
                        let mut remaining_steps = remaining_steps.clone();
                        remaining_steps.remove(0);

                        // Create a new trip state with the updated current_step
                        // and remaining_steps
                        let trip_state = self.create_intermediate_trip_state(
                            state.trip_state(),
                            user_location,
                            current_step,
                            remaining_steps,
                            remaining_waypoints,
                            deviation,
                        );

                        // Reset condition state on every step advance. Auto-advance gets a fresh
                        // condition via `should_advance_step` returning `advance_to_new_instance`,
                        // but manual advance bypasses that — without this reset, stateful latches
                        // would leak from the previous step into the next one.
                        NavState::new(trip_state, state.step_advance_condition().new_instance())
                    }
                    StepAdvanceStatus::EndOfRoute => NavState::complete(user_location, summary),
                }
            }
            // Pass through
            TripState::Idle { .. } | TripState::Complete { .. } => state.clone(),
        }
    }

    /// Updates the user's current location and updates the navigation state accordingly.
    ///
    /// # Panics
    ///
    /// If there is no current step ([`TripState::Navigating`] has an empty `remainingSteps` value),
    /// this function will panic.
    fn update_user_location(&self, location: UserLocation, state: NavState) -> NavState {
        // One update can advance through many steps ("speed run" behavior),
        // for example when the user rejoins the route far ahead of the current step.
        // Loop instead of recursing,
        // so the stack depth does not grow with the number of skipped steps
        // (mobile platforms run navigation on threads with small stacks).
        let mut state = state;
        loop {
            match self.update_user_location_once(location, &state) {
                ControlFlow::Continue(next) => state = next,
                ControlFlow::Break(done) => return done,
            }
        }
    }
}

// Shared functionality for the navigation controller that is not exported by `UniFFI`.
impl NavigationController {
    /// Applies a location update to the current step and advances at most one step.
    ///
    /// Returns [`ControlFlow::Continue`] when the controller advanced
    /// and should evaluate the same location against the new current step.
    fn update_user_location_once(
        &self,
        location: UserLocation,
        state: &NavState,
    ) -> ControlFlow<NavState, NavState> {
        match state.trip_state() {
            TripState::Navigating {
                remaining_steps,
                ref remaining_waypoints,
                summary,
                ..
            } => {
                // Remaining steps is empty, the route is finished.
                let Some(current_step) = remaining_steps.first().cloned() else {
                    return ControlFlow::Break(NavState::complete(location, summary));
                };

                // Trim the remaining waypoints if needed.
                let waypoints_result = self
                    .get_new_waypoints(&state.trip_state(), WaypointCheckEvent::LocationUpdated);
                let remaining_waypoints = match waypoints_result {
                    WaypointAdvanceResult::Unchanged => remaining_waypoints.clone(),
                    WaypointAdvanceResult::Changed(new_waypoints) => new_waypoints,
                };

                let deviation = self
                    .config
                    .route_deviation_tracking
                    .check_route_deviation(&self.route, &state.trip_state());

                let is_arriving = remaining_steps.len() <= 2;
                let intermediate_trip_state = self.create_intermediate_trip_state(
                    state.trip_state(),
                    location,
                    current_step,
                    remaining_steps,
                    remaining_waypoints,
                    deviation,
                );

                // Get the step advance condition result.
                let step_advance_result = if is_arriving {
                    self.config
                        .arrival_step_advance_condition
                        .should_advance_step(intermediate_trip_state.clone())
                } else {
                    state
                        .step_advance_condition()
                        .should_advance_step(intermediate_trip_state.clone())
                };

                let should_advance = step_advance_result.should_advance();
                let intermediate_nav_state =
                    NavState::new(intermediate_trip_state, step_advance_result.next_iteration);

                if should_advance {
                    // Advance to the next step
                    let updated_state = self.advance_to_next_step(intermediate_nav_state);

                    return if is_arriving {
                        ControlFlow::Break(updated_state)
                    } else {
                        // Evaluate the same location against the next step ("speed run" behavior)
                        ControlFlow::Continue(updated_state)
                    };
                }

                ControlFlow::Break(intermediate_nav_state)
            }
            // Pass through
            TripState::Idle { .. } | TripState::Complete { .. } => {
                ControlFlow::Break(state.clone())
            }
        }
    }

    /// Create an intermediate trip state with updated values,
    /// but does _not_ advance to the next step or handle arrival.
    ///
    /// Parameters:
    /// - `trip_state`: The existing/last trip state.
    /// - `location`: The user's current location.
    /// - `current_step`: The current route step.
    /// - `remaining_steps`: The remaining route steps.
    /// - `remaining_waypoints`: The remaining waypoints.
    ///
    /// Returns:
    /// - `TripState`: The intermediate trip state.
    fn create_intermediate_trip_state(
        &self,
        trip_state: TripState,
        current_user_location: UserLocation,
        current_step: RouteStep,
        remaining_steps: Vec<RouteStep>,
        remaining_waypoints: Vec<Waypoint>,
        deviation: RouteDeviation,
    ) -> TripState {
        match trip_state {
            TripState::Navigating {
                user_location: previous_user_location,
                snapped_user_location: previous_snapped_user_location,
                current_step_geometry_index: previous_index,
                remaining_steps: previous_steps,
                summary: previous_summary,
                ..
            } => {
                // Advancing removes the first step. Its indices have no meaning
                // on the next step, even if the two geometries overlap.
                let same_step = previous_steps.len() == remaining_steps.len();
                let current_step_linestring = current_step.get_linestring();
                let (current_step_geometry_index, snapped_user_location) = self.snap_user_to_line(
                    current_user_location,
                    &current_step_linestring,
                    if same_step { previous_index } else { None },
                );

                // Update trip summary with accumulated distance
                let updated_summary = previous_summary.update(
                    &previous_user_location,
                    &current_user_location,
                    &previous_snapped_user_location,
                    &snapped_user_location,
                );

                let progress = trip_progress_at_segment(
                    &snapped_user_location.into(),
                    &current_step_linestring,
                    &remaining_steps,
                    current_step_geometry_index,
                );

                // Visual + spoken instructions are derived from the *snapped* distance to
                // the next maneuver. When the user is completely off the route, that snap
                // is geometrically unsound: a user laterally far from the route still
                // projects onto it somewhere, and the resulting "distance to next maneuver"
                // is the phantom snap's distance, not the user's. Surfacing instructions
                // paced off that phantom distance produces wrong countdowns to maneuvers
                // the user can't take from their current position. Suppress both while
                // completely off-route — the deviation flag (and the consumer's own alert)
                // is the right cue to surface; resume normal instruction emission on
                // return. `OffStepOnRoute` is intentionally not suppressed: the user is
                // still on the route polyline, and the step-advance flow will reconcile
                // shortly. Apps that don't want any of this policy can configure
                // `RouteDeviationTracking::None`.
                let (visual_instruction, spoken_instruction) =
                    if deviation.is_completely_off_route() {
                        (None, None)
                    } else {
                        (
                            current_step
                                .get_active_visual_instruction(progress.distance_to_next_maneuver)
                                .cloned(),
                            current_step
                                .get_current_spoken_instruction(progress.distance_to_next_maneuver)
                                .cloned(),
                        )
                    };
                let annotation_json = current_step_geometry_index
                    .and_then(|index| current_step.get_annotation_at_current_index(index));

                TripState::Navigating {
                    current_step_geometry_index,
                    user_location: current_user_location,
                    snapped_user_location,
                    remaining_steps,
                    remaining_waypoints,
                    progress,
                    summary: updated_summary,
                    deviation,
                    visual_instruction,
                    spoken_instruction,
                    annotation_json,
                }
            }
            // Pass through
            TripState::Idle { .. } | TripState::Complete { .. } => trip_state,
        }
    }

    /// Snaps the user's location to the route line and updates the user's course if necessary.
    ///
    /// This bundles all work related to snapping the user's location to the route line and is not intended to be exported.
    ///
    /// Returns the index of the closest segment origin to the snapped user location as well as the snapped user location.
    fn snap_user_to_line(
        &self,
        location: UserLocation,
        line: &LineString,
        previous_index: Option<u64>,
    ) -> (Option<u64>, UserLocation) {
        // Snap the user's latitude and longitude to the line.
        let snapped_user_location = snap_user_location_to_line(location, line);

        // Get the index of the closest segment origin to the snapped user location.
        let current_step_geometry_index =
            closest_segment_index(&snapped_user_location.into(), line, previous_index);

        // Snap the user's course to the line if the configuration specifies it.
        let snapped_with_course: UserLocation = match &self.config.snapped_location_course_filtering
        {
            models::CourseFiltering::SnapToRoute => {
                apply_snapped_course(snapped_user_location, current_step_geometry_index, line)
            }
            models::CourseFiltering::Raw => snapped_user_location,
        };

        (current_step_geometry_index, snapped_with_course)
    }

    /// Process waypoint advance
    fn get_new_waypoints(
        &self,
        state: &TripState,
        event: WaypointCheckEvent,
    ) -> WaypointAdvanceResult {
        let checker = WaypointAdvanceChecker {
            mode: self.config.waypoint_advance,
        };
        checker.get_new_waypoints(state, event)
    }
}

/// JavaScript wrapper for `NavigationController`.
/// This wrapper is required because `NavigationController` cannot be directly converted to a JavaScript object
/// and requires serialization/deserialization of its methods' inputs and outputs.
#[cfg(feature = "wasm-bindgen")]
#[wasm_bindgen(js_name = NavigationController)]
pub struct JsNavigationController(Arc<dyn Navigator>);

#[cfg(feature = "wasm-bindgen")]
#[wasm_bindgen(js_class = NavigationController)]
impl JsNavigationController {
    #[wasm_bindgen(constructor)]
    pub fn new(
        route: JsValue,
        config: JsValue,
        should_record: JsValue,
    ) -> Result<JsNavigationController, JsValue> {
        let route: Route = serde_wasm_bindgen::from_value(route)?;
        let config: SerializableNavigationControllerConfig =
            serde_wasm_bindgen::from_value(config)?;
        let should_record: bool = serde_wasm_bindgen::from_value(should_record)?;

        Ok(JsNavigationController(create_navigator(
            route,
            config.into(),
            should_record,
        )))
    }

    #[wasm_bindgen(js_name = getInitialState)]
    pub fn get_initial_state(&self, location: JsValue) -> Result<JsValue, JsValue> {
        let location: UserLocation = serde_wasm_bindgen::from_value(location)?;
        let nav_state = self.0.get_initial_state(location);
        let result: SerializableNavState = nav_state.into();

        serde_wasm_bindgen::to_value(&result).map_err(|e| JsValue::from_str(&format!("{:?}", e)))
    }

    #[wasm_bindgen(js_name = advanceToNextStep)]
    pub fn advance_to_next_step(&self, state: JsValue) -> Result<JsValue, JsValue> {
        let state: SerializableNavState = serde_wasm_bindgen::from_value(state)?;
        let new_state = self.0.advance_to_next_step(state.into());

        serde_wasm_bindgen::to_value(&SerializableNavState::from(new_state))
            .map_err(|e| JsValue::from_str(&format!("{:?}", e)))
    }

    #[wasm_bindgen(js_name = updateUserLocation)]
    pub fn update_user_location(
        &self,
        location: JsValue,
        state: JsValue,
    ) -> Result<JsValue, JsValue> {
        let location: UserLocation = serde_wasm_bindgen::from_value(location)?;
        let state: SerializableNavState = serde_wasm_bindgen::from_value(state)?;
        let new_state = self.0.update_user_location(location, state.into());

        serde_wasm_bindgen::to_value(&SerializableNavState::from(new_state))
            .map_err(|e| JsValue::from_str(&format!("{:?}", e)))
    }
}

#[cfg(test)]
mod tests {
    use super::step_advance::StepAdvanceCondition;
    use super::*;
    use crate::navigation_controller::step_advance::conditions::{
        DistanceEntryAndExitCondition, DistanceToEndOfStepCondition,
    };
    use crate::navigation_controller::test_helpers::{
        get_test_navigation_controller_config, nav_controller_insta_settings,
    };
    use crate::routing_adapters::osrm::models::OsrmWaypointProperties;
    use crate::simulation::{
        LocationBias, advance_location_simulation, location_simulation_from_route,
    };
    use crate::test_utils::{TestRoute, redact_properties};
    use std::sync::Arc;

    fn test_full_route_state_snapshot(
        route: Route,
        step_advance_condition: Arc<dyn StepAdvanceCondition>,
        should_record: bool,
    ) -> (Arc<dyn Navigator>, Vec<NavState>) {
        let mut simulation_state =
            location_simulation_from_route(&route, Some(10.0), LocationBias::None)
                .expect("Unable to create simulation");

        let controller = create_navigator(
            route,
            get_test_navigation_controller_config(step_advance_condition),
            should_record,
        );

        let mut state = controller.get_initial_state(simulation_state.current_location);
        let mut states = vec![state.clone()];
        loop {
            let new_simulation_state = advance_location_simulation(&simulation_state);
            let new_state =
                controller.update_user_location(new_simulation_state.current_location, state);

            match new_state.trip_state() {
                TripState::Idle { .. } => {}
                TripState::Navigating {
                    current_step_geometry_index,
                    ref remaining_steps,
                    ref deviation,
                    ..
                } => {
                    if let Some(index) = current_step_geometry_index {
                        let geom_length = remaining_steps[0].geometry.len() as u64;
                        // Regression test that the geometry index is valid
                        assert!(
                            index < geom_length,
                            "index = {index}, geom_length = {geom_length}"
                        );
                    }

                    // Regression test that we are never marked as completely off the route.
                    // We used to encounter this with relative step advance on self-intersecting
                    // routes, for example. OffStepOnRoute is acceptable
                    // (on the route, just a different step).
                    assert!(
                        !deviation.is_completely_off_route(),
                        "User should never be completely off route during simulation, got: {deviation:?}"
                    );
                }
                TripState::Complete { .. } => {
                    states.push(new_state);
                    break;
                }
            }

            simulation_state = new_simulation_state;
            state = new_state.clone();
            states.push(new_state);
        }

        (controller, states)
    }

    // Full simulations for several routes with different settings

    #[test]
    fn test_extended_exact_distance() {
        nav_controller_insta_settings().bind(|| {
            let (_, states) = test_full_route_state_snapshot(
                TestRoute::ValhallaExtended.first_route(),
                Arc::new(DistanceToEndOfStepCondition {
                    distance: 0,
                    minimum_horizontal_accuracy: 0,
                }),
                false,
            );
            insta::assert_yaml_snapshot!(states
                .into_iter()
                .map(|state| state.trip_state())
                .collect::<Vec<_>>(), {
                    ".**.remainingWaypoints[].properties" => insta::dynamic_redaction(redact_properties::<OsrmWaypointProperties>),
                    ".**.remaining_waypoints[].properties" => insta::dynamic_redaction(redact_properties::<OsrmWaypointProperties>),
                });
        });
    }

    #[test]
    fn test_extended_relative_linestring() {
        nav_controller_insta_settings().bind(|| {
            let (_, states) = test_full_route_state_snapshot(
                TestRoute::ValhallaExtended.first_route(),
                Arc::new(DistanceEntryAndExitCondition::exact()),
                false,
            );
            insta::assert_yaml_snapshot!(states
                .into_iter()
                .map(|state| state.trip_state())
                .collect::<Vec<_>>(), {
                    ".**.remainingWaypoints[].properties" => insta::dynamic_redaction(redact_properties::<OsrmWaypointProperties>),
                    ".**.remaining_waypoints[].properties" => insta::dynamic_redaction(redact_properties::<OsrmWaypointProperties>),
                });
        });
    }

    #[test]
    fn repeated_crossing_uses_the_previous_segment_only_within_the_same_step() {
        use crate::deviation_detection::RouteDeviationTracking;
        use crate::navigation_controller::models::CourseFiltering;
        use crate::navigation_controller::step_advance::conditions::ManualStepCondition;
        use crate::navigation_controller::test_helpers::{
            gen_route_from_steps, gen_route_step_with_coords,
        };
        use crate::test_utils::make_user_location;
        use approx::assert_abs_diff_eq;
        use geo::coord;

        // Cross the origin eastbound, loop around the block, then cross southbound.
        let crossing = coord!(x: 0.0, y: 0.0);
        let step = gen_route_step_with_coords(vec![
            coord!(x: -0.001, y: 0.0),
            crossing,
            coord!(x: 0.001, y: 0.0),
            coord!(x: 0.001, y: 0.001),
            coord!(x: 0.0, y: 0.001),
            crossing,
            coord!(x: 0.0, y: -0.001),
        ]);
        let route = gen_route_from_steps(vec![step.clone(), step]);
        let config = NavigationControllerConfig {
            route_deviation_tracking: RouteDeviationTracking::None,
            snapped_location_course_filtering: CourseFiltering::SnapToRoute,
            arrival_step_advance_condition: Arc::new(ManualStepCondition),
            ..get_test_navigation_controller_config(Arc::new(ManualStepCondition))
        };
        let controller = create_navigator(route, config, false);
        let at = |x, y| make_user_location(coord!(x: x, y: y), 3.0);
        let check = |state: &NavState, expected_index, metres, bearing| {
            let TripState::Navigating {
                current_step_geometry_index,
                snapped_user_location,
                progress,
                ..
            } = state.trip_state()
            else {
                panic!("expected navigation to continue");
            };
            assert_eq!(current_step_geometry_index, Some(expected_index));
            assert_abs_diff_eq!(progress.distance_to_next_maneuver, metres, epsilon = 0.01);
            assert_eq!(
                snapped_user_location.course_over_ground.unwrap().degrees,
                bearing
            );
        };

        let mut state = controller.get_initial_state(at(-0.001, 0.0));
        state = controller.update_user_location(at(0.0, 0.0), state);
        check(&state, 0, 555.98, 90);
        state = controller.update_user_location(at(0.0, 0.0001), state);
        check(&state, 4, 122.31, 180);
        state = controller.update_user_location(at(0.0, 0.0), state);
        check(&state, 4, 111.20, 180);

        let advanced = controller.advance_to_next_step(state.clone());
        check(&advanced, 0, 555.98, 90);

        state = controller.update_user_location(at(0.0, -0.0001), state);
        check(&state, 5, 100.08, 180);
        // History must not prevent a real move back onto an earlier segment.
        state = controller.update_user_location(at(-0.0001, 0.0), state);
        check(&state, 0, 567.09, 90);
    }

    #[test]
    fn test_self_intersecting_exact_distance() {
        nav_controller_insta_settings().bind(|| {
            let (_, states) = test_full_route_state_snapshot(
                TestRoute::ValhallaSelfIntersecting.first_route(),
                Arc::new(DistanceToEndOfStepCondition {
                    distance: 0,
                    minimum_horizontal_accuracy: 0,
                }),
                false,
            );
            insta::assert_yaml_snapshot!(states
                .into_iter()
                .map(|state| state.trip_state())
                .collect::<Vec<_>>(), {
                    ".**.remainingWaypoints[].properties" => insta::dynamic_redaction(redact_properties::<OsrmWaypointProperties>),
                    ".**.remaining_waypoints[].properties" => insta::dynamic_redaction(redact_properties::<OsrmWaypointProperties>),
                });
        });
    }

    #[test]
    fn test_self_intersecting_relative_linestring() {
        nav_controller_insta_settings().bind(|| {
            let (_, states) = test_full_route_state_snapshot(
                TestRoute::ValhallaSelfIntersecting.first_route(),
                Arc::new(DistanceEntryAndExitCondition::exact()),
                false,
            );
            insta::assert_yaml_snapshot!(states
                .into_iter()
                .map(|state| state.trip_state())
                .collect::<Vec<_>>(), {
                    ".**.remainingWaypoints[].properties" => insta::dynamic_redaction(redact_properties::<OsrmWaypointProperties>),
                    ".**.remaining_waypoints[].properties" => insta::dynamic_redaction(redact_properties::<OsrmWaypointProperties>),
                });
        });
    }

    #[test]
    fn test_self_intersecting_relative_linestring_min_line_distance() {
        nav_controller_insta_settings().bind(|| {
            let (_, states) = test_full_route_state_snapshot(
                TestRoute::ValhallaSelfIntersecting.first_route(),
                Arc::new(DistanceToEndOfStepCondition {
                    distance: 0,
                    minimum_horizontal_accuracy: 0,
                }),
                false,
            );
            insta::assert_yaml_snapshot!(states
                .into_iter()
                .map(|state| state.trip_state())
                .collect::<Vec<_>>(), {
                    ".**.remainingWaypoints[].properties" => insta::dynamic_redaction(redact_properties::<OsrmWaypointProperties>),
                    ".**.remaining_waypoints[].properties" => insta::dynamic_redaction(redact_properties::<OsrmWaypointProperties>),
                });
        });
    }

    #[test]
    fn test_roundabout_exact_distance() {
        nav_controller_insta_settings().bind(|| {
            let (_, states) = test_full_route_state_snapshot(
                TestRoute::ValhallaWithRoundabouts.first_route(),
                Arc::new(DistanceToEndOfStepCondition {
                    distance: 0,
                    minimum_horizontal_accuracy: 0,
                }),
                false,
            );
            insta::assert_yaml_snapshot!(states
                .into_iter()
                .map(|state| state.trip_state())
                .collect::<Vec<_>>(), {
                    ".**.remainingWaypoints[].properties" => insta::dynamic_redaction(redact_properties::<OsrmWaypointProperties>),
                    ".**.remaining_waypoints[].properties" => insta::dynamic_redaction(redact_properties::<OsrmWaypointProperties>),
                });
        });
    }

    /// Off-route should suppress visual + spoken instructions, because they are derived
    /// from the snapped distance to the next maneuver — which is geometrically unsound
    /// when the user is laterally far from the route. Returning to the route should
    /// resume normal emission.
    #[test]
    fn test_off_route_suppresses_instructions() {
        use crate::deviation_detection::RouteDeviationTracking;
        use crate::navigation_controller::models::{CourseFiltering, WaypointAdvanceMode};
        use crate::navigation_controller::step_advance::conditions::ManualStepCondition;
        use crate::test_utils::make_user_location;
        use geo::coord;

        let route = TestRoute::Valhalla.first_route();
        let start_coord = route.geometry[0];

        // ManualStepCondition keeps the test focused on instruction emission — no automatic
        // step advancement can perturb the current step across calls.
        // StaticThreshold with tight thresholds: any noticeable lateral offset trips deviation.
        let config = NavigationControllerConfig {
            waypoint_advance: WaypointAdvanceMode::WaypointWithinRange(100.0),
            route_deviation_tracking: RouteDeviationTracking::StaticThreshold {
                minimum_horizontal_accuracy: 20,
                max_acceptable_deviation: 30.0,
            },
            snapped_location_course_filtering: CourseFiltering::Raw,
            step_advance_condition: Arc::new(ManualStepCondition),
            arrival_step_advance_condition: Arc::new(ManualStepCondition),
        };

        let controller = create_navigator(route, config, false);

        let on_route_loc = make_user_location(coord!(x: start_coord.lng, y: start_coord.lat), 5.0);

        // 1. Initial state at the route start: on-route, instructions populated.
        let initial = controller.get_initial_state(on_route_loc.clone());
        let (initial_visual, initial_spoken) = match initial.trip_state() {
            TripState::Navigating {
                deviation,
                visual_instruction,
                spoken_instruction,
                ..
            } => {
                assert_eq!(
                    deviation,
                    RouteDeviation::NoDeviation,
                    "initial state at the route start should be on-route"
                );
                assert!(
                    visual_instruction.is_some() || spoken_instruction.is_some(),
                    "Valhalla fixture's first step has voice + banner instructions; \
                     at least one should be populated when on-route at the start"
                );
                (visual_instruction, spoken_instruction)
            }
            other => panic!("expected Navigating, got {other:?}"),
        };

        // 2. Update with a wildly off-route location.
        // Offset by ~0.5° (~55 km) so the location is unambiguously far from every step
        // in the route, regardless of where the route winds. The deviation check scans all
        // remaining steps and returns NoDeviation if the user is close to any of them.
        //
        // Note: `update_user_location` computes deviation against the *previous* trip
        // state's user_location (mod.rs:289), so the deviation flag lags one tick. The
        // first off-route update therefore still reports NoDeviation; the second flips it
        // to `Deviation { kind: CompletelyOffRoute }` (the user is 55km from every step),
        // and that is when instruction suppression activates.
        let off_route_loc = make_user_location(
            coord!(x: start_coord.lng + 0.5, y: start_coord.lat + 0.5),
            5.0,
        );
        let off_state_lagged = controller.update_user_location(off_route_loc.clone(), initial);
        let off_state = controller.update_user_location(off_route_loc, off_state_lagged);
        match off_state.trip_state() {
            TripState::Navigating {
                deviation,
                visual_instruction,
                spoken_instruction,
                ..
            } => {
                assert!(
                    deviation.is_completely_off_route(),
                    "expected CompletelyOffRoute on second off-route tick, got {deviation:?}"
                );
                assert!(
                    visual_instruction.is_none(),
                    "visual_instruction must be None while completely off-route, got {visual_instruction:?}"
                );
                assert!(
                    spoken_instruction.is_none(),
                    "spoken_instruction must be None while completely off-route, got {spoken_instruction:?}"
                );
            }
            other => panic!("expected Navigating, got {other:?}"),
        };

        // 3. Update back to the on-route location. The first return tick still carries
        // the lagged CompletelyOffRoute flag (deviation is computed from the previous
        // user_location, which was off-route), so update twice to clear the lag.
        let recovered_lagged = controller.update_user_location(on_route_loc.clone(), off_state);
        let recovered = controller.update_user_location(on_route_loc, recovered_lagged);
        match recovered.trip_state() {
            TripState::Navigating {
                deviation,
                visual_instruction,
                spoken_instruction,
                ..
            } => {
                assert_eq!(
                    deviation,
                    RouteDeviation::NoDeviation,
                    "expected to be back on route at the same starting coordinate"
                );
                assert_eq!(
                    visual_instruction, initial_visual,
                    "visual_instruction should resume emission on return to route"
                );
                assert_eq!(
                    spoken_instruction, initial_spoken,
                    "spoken_instruction should resume emission on return to route"
                );
            }
            other => panic!("expected Navigating, got {other:?}"),
        };
    }

    /// Starting a route with an off-route initial location should also suppress instructions —
    /// covers the `get_initial_state` path in addition to the `update_user_location` path.
    #[test]
    fn test_off_route_initial_state_suppresses_instructions() {
        use crate::deviation_detection::RouteDeviationTracking;
        use crate::navigation_controller::models::{CourseFiltering, WaypointAdvanceMode};
        use crate::navigation_controller::step_advance::conditions::ManualStepCondition;
        use crate::test_utils::make_user_location;
        use geo::coord;

        let route = TestRoute::Valhalla.first_route();
        let start_coord = route.geometry[0];

        let config = NavigationControllerConfig {
            waypoint_advance: WaypointAdvanceMode::WaypointWithinRange(100.0),
            route_deviation_tracking: RouteDeviationTracking::StaticThreshold {
                minimum_horizontal_accuracy: 20,
                max_acceptable_deviation: 30.0,
            },
            snapped_location_course_filtering: CourseFiltering::Raw,
            step_advance_condition: Arc::new(ManualStepCondition),
            arrival_step_advance_condition: Arc::new(ManualStepCondition),
        };

        let controller = create_navigator(route, config, false);

        // User opens the app already off-route from the planned start.
        // Offset by ~0.5° (~55 km) so the location is unambiguously far from every step
        // in the route, regardless of where the route winds. The deviation check scans all
        // remaining steps and returns NoDeviation if the user is close to any of them.
        let off_route_loc = make_user_location(
            coord!(x: start_coord.lng + 0.5, y: start_coord.lat + 0.5),
            5.0,
        );
        let initial = controller.get_initial_state(off_route_loc);
        match initial.trip_state() {
            TripState::Navigating {
                deviation,
                visual_instruction,
                spoken_instruction,
                ..
            } => {
                assert!(
                    deviation.is_completely_off_route(),
                    "expected CompletelyOffRoute on initial state at off-route location, got {deviation:?}"
                );
                assert!(
                    visual_instruction.is_none(),
                    "initial visual_instruction must be None when starting off-route"
                );
                assert!(
                    spoken_instruction.is_none(),
                    "initial spoken_instruction must be None when starting off-route"
                );
            }
            other => panic!("expected Navigating, got {other:?}"),
        };
    }

    /// Stateful step advance conditions must have their per-step state reset whenever
    /// a step advances, regardless of how the advance was triggered. Auto-advance is
    /// reset upstream by `should_advance_step` returning `advance_to_new_instance`,
    /// but manual advance — direct calls to `Navigator::advance_to_next_step` — must
    /// also reset, otherwise per-step latches leak into the next step.
    #[test]
    fn test_manual_advance_resets_condition_state() {
        use crate::deviation_detection::RouteDeviationTracking;
        use crate::navigation_controller::models::{CourseFiltering, WaypointAdvanceMode};
        use crate::navigation_controller::step_advance::SerializableStepAdvanceCondition;
        use crate::test_utils::make_user_location;
        use geo::coord;

        let route = TestRoute::Valhalla.first_route();
        let start_coord = route.geometry[0];

        // Build a pre-latched condition via the public serializable form, since the
        // concrete struct's fields are crate-private.
        let pre_latched: Arc<dyn StepAdvanceCondition> =
            SerializableStepAdvanceCondition::DistanceEntryExit {
                distance_to_end_of_step: 20,
                distance_after_end_step: 5,
                minimum_horizontal_accuracy: 25,
                has_reached_end_of_current_step: true,
            }
            .into();

        let config = NavigationControllerConfig {
            waypoint_advance: WaypointAdvanceMode::WaypointWithinRange(100.0),
            route_deviation_tracking: RouteDeviationTracking::None,
            snapped_location_course_filtering: CourseFiltering::Raw,
            step_advance_condition: Arc::clone(&pre_latched),
            arrival_step_advance_condition: Arc::clone(&pre_latched),
        };

        let controller = create_navigator(route, config, false);
        let initial = controller.get_initial_state(make_user_location(
            coord!(x: start_coord.lng, y: start_coord.lat),
            5.0,
        ));

        // Replace the initial state's condition with the pre-latched one to simulate
        // having reached the end of the current step on a previous tick.
        let state_with_latch = NavState::new(initial.trip_state(), pre_latched);

        // Manual advance bypasses `should_advance_step` and `advance_to_new_instance`.
        let advanced = controller.advance_to_next_step(state_with_latch);

        match advanced.step_advance_condition().to_js() {
            SerializableStepAdvanceCondition::DistanceEntryExit {
                has_reached_end_of_current_step,
                ..
            } => assert!(
                !has_reached_end_of_current_step,
                "Manual advance must reset the carried condition's latch state"
            ),
            other => panic!("expected DistanceEntryExit, got {other:?}"),
        }
    }

    /// A single location update that lands many steps ahead of the current step
    /// must advance through all of them without growing the stack once per step.
    ///
    /// This is the "speed run" behavior from #715.
    /// It happens when a session is restored at the start of a long route,
    /// or when the user rejoins the route far ahead of the current step.
    /// Mobile platforms run navigation on threads with small stacks
    /// (512 KiB is the iOS secondary thread default),
    /// so this test runs the update on an even smaller one.
    #[test]
    fn test_speed_run_skipping_many_steps_uses_bounded_stack() {
        use crate::deviation_detection::RouteDeviationTracking;
        use crate::navigation_controller::models::{CourseFiltering, WaypointAdvanceMode};
        use crate::navigation_controller::step_advance::conditions::{
            DeviationCalculationPolicy, DistanceFromStepCondition,
        };
        use crate::navigation_controller::test_helpers::{
            gen_dummy_route_step, gen_route_from_steps,
        };
        use crate::test_utils::make_user_location;
        use geo::coord;

        const STEP_COUNT: usize = 1_000;
        const TARGET_STEP: usize = 800;
        // Roughly 111 meters per step along the equator.
        const STEP_LENGTH_DEGREES: f64 = 0.001;

        let handle = std::thread::Builder::new()
            .name("speed-run-stack".to_string())
            .stack_size(256 * 1024)
            .spawn(|| {
                let steps = (0..STEP_COUNT)
                    .map(|i| {
                        gen_dummy_route_step(
                            i as f64 * STEP_LENGTH_DEGREES,
                            0.0,
                            (i + 1) as f64 * STEP_LENGTH_DEGREES,
                            0.0,
                        )
                    })
                    .collect();
                let route = gen_route_from_steps(steps);

                // Same configuration as the report in #964.
                let step_advance_condition: Arc<dyn StepAdvanceCondition> =
                    Arc::new(DistanceFromStepCondition {
                        distance: 35,
                        minimum_horizontal_accuracy: 20,
                        calculation_policy: DeviationCalculationPolicy::WhileOnRoute,
                    });
                let config = NavigationControllerConfig {
                    waypoint_advance: WaypointAdvanceMode::WaypointWithinRange(100.0),
                    route_deviation_tracking: RouteDeviationTracking::StaticThreshold {
                        minimum_horizontal_accuracy: 20,
                        max_acceptable_deviation: 30.0,
                    },
                    snapped_location_course_filtering: CourseFiltering::Raw,
                    step_advance_condition: Arc::clone(&step_advance_condition),
                    arrival_step_advance_condition: step_advance_condition,
                };
                let controller = create_navigator(route, config, false);

                let initial =
                    controller.get_initial_state(make_user_location(coord!(x: 0.0, y: 0.0), 5.0));

                // Jump to the middle of the target step in a single update.
                let target_lng = (TARGET_STEP as f64 + 0.5) * STEP_LENGTH_DEGREES;
                let updated = controller.update_user_location(
                    make_user_location(coord!(x: target_lng, y: 0.0), 5.0),
                    initial,
                );

                match updated.trip_state() {
                    TripState::Navigating {
                        remaining_steps, ..
                    } => remaining_steps.len(),
                    other => panic!("expected Navigating, got {other:?}"),
                }
            })
            .expect("failed to spawn the test thread");

        let remaining_step_count = handle
            .join()
            .expect("the location update panicked on the test thread");
        assert_eq!(remaining_step_count, STEP_COUNT - TARGET_STEP);
    }
}
