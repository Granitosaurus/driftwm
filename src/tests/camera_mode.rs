//! Camera mode (`toggle-camera-mode`): the pointer is frozen and hidden while its motion pans
//! the viewport, and no client sees it. Nothing here goes through the compositor's own helper:
//! it is real relative pointer motion, as a mouse or TrackPoint sends it.

use smithay::utils::Point;

use crate::state::StageWindow;

use super::input_backend::{FakeDevice, pointer_relative_motion, pointer_to_screen};
use super::{Fixture, config, map_window, park_view, window_by_app_id};

/// One output at the canvas origin, zoom 1, the pointer in the middle of it.
fn setup(toml: &str) -> Fixture {
    let mut f = Fixture::with_config(config(toml));
    f.add_output(1, (1920, 1080));
    park_view(&mut f, Point::from((0.0, 0.0)), 1.0);
    pointer_to_screen(&mut f, &FakeDevice::mouse(), Point::from((960.0, 540.0)));
    f
}

fn motion(f: &mut Fixture, dx: f64, dy: f64) {
    pointer_relative_motion(f, &FakeDevice::mouse(), Point::from((dx, dy)));
}

/// By default camera mode drags the canvas: the view moves against the pointer's motion.
#[test]
fn motion_pans_the_view_against_the_pointer_by_default() {
    let mut f = setup("");
    f.state().set_camera_mode(true);
    let before = f.state().camera();

    motion(&mut f, 20.0, 10.0);

    let after = f.state().camera();
    assert!(
        after.x < before.x && after.y < before.y,
        "the view followed the motion the other way: {before:?} -> {after:?}"
    );
}

/// `camera_mode_invert = true` turns that round: the camera follows the pointer.
#[test]
fn camera_mode_invert_makes_the_camera_follow_the_pointer() {
    let mut f = setup("[navigation]\ncamera_mode_invert = true\n");
    f.state().set_camera_mode(true);
    let before = f.state().camera();

    motion(&mut f, 20.0, 10.0);

    let after = f.state().camera();
    assert!(
        after.x > before.x && after.y > before.y,
        "the view followed the motion: {before:?} -> {after:?}"
    );
}

/// With camera mode off, the same motion moves the pointer and leaves the view alone.
#[test]
fn without_camera_mode_the_same_motion_leaves_the_view_alone() {
    let mut f = setup("");
    let before = f.state().camera();

    motion(&mut f, 20.0, 10.0);

    assert_eq!(
        f.state().camera(),
        before,
        "the pointer moved, not the view"
    );
}

/// Toggling it off ends the panning.
#[test]
fn leaving_camera_mode_stops_the_panning() {
    let mut f = setup("");
    f.state().set_camera_mode(true);
    motion(&mut f, 20.0, 0.0);
    f.state().set_camera_mode(false);
    let at_exit = f.state().camera();

    motion(&mut f, 20.0, 0.0);

    assert_eq!(f.state().camera(), at_exit, "motion no longer pans");
}

/// The hidden cursor is over nothing: a window under it gets no pointer focus.
#[test]
fn a_window_under_the_hidden_cursor_gets_no_pointer_focus() {
    let mut f = Fixture::with_config(config(""));
    f.add_output(1, (1920, 1080));
    park_view(&mut f, Point::from((0.0, 0.0)), 1.0);
    let id = f.add_client();
    map_window(&mut f, id, "app", (400, 300));
    let window = StageWindow::Client(window_by_app_id(&mut f, "app").unwrap());
    f.state().map_window(window, (0, 0), false);
    let over_window = Point::from((100.0, 70.0));

    assert!(
        f.state()
            .pointer_focus_under(over_window, over_window)
            .is_some(),
        "precondition: the window is under the point"
    );
    f.state().set_camera_mode(true);
    assert!(
        f.state()
            .pointer_focus_under(over_window, over_window)
            .is_none(),
        "in camera mode no client sees the pointer"
    );
}
