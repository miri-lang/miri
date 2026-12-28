// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The hint under the canvas of a generated `index.html`.
//!
//! The page tells its reader only the gestures the program reacts to: the
//! frame inputs its frame passes read. A program that reads no input shows no
//! hint, and only a program that reads the drag gets the grab cursor.

use super::headless_runner::build_bundle;
use std::fs;

/// A frame that follows the pointer and reacts to a click.
const POINTER_AND_CLICK: &str = r#"
use system.collections.array

gpu var paint = Array<f32, 16>()

gpu frame
    gpu forall i in 0..16
        var v = frame.mouse_x + frame.mouse_y
        if frame.clicked
            v = 1.0
        paint[i] = v
"#;

/// A frame that pans with the drag while the button is held and zooms with
/// the wheel. The held button is part of the drag, so it is not named apart.
const DRAG_AND_WHEEL: &str = r#"
use system.collections.array

gpu var paint = Array<f32, 16>()

gpu frame
    gpu forall i in 0..16
        var v = frame.wheel
        if frame.mouse_down
            v = v + frame.drag_dx + frame.drag_dy
        paint[i] = v
"#;

/// A frame that reads the clock and the frame counter, and no input.
const CLOCK_ONLY: &str = r#"
use system.collections.array

gpu var paint = Array<f32, 16>()

gpu frame
    gpu forall i in 0..16
        paint[i] = frame.time + (frame.index as f32)
"#;

/// A program with no frame pass at all.
const NO_FRAME: &str = r#"
use system.collections.array

gpu var paint = Array<f32, 16>()

gpu forall i in 0..16
    paint[i] = 1.0
"#;

fn index_html(source: &str) -> String {
    let bundle = build_bundle(source);
    fs::read_to_string(bundle.join("index.html")).expect("read index.html")
}

/// The text of the page's hint, or `None` when the page has none.
fn hint_text(html: &str) -> Option<&str> {
    let open = r#"<span class="hint">"#;
    let start = html.find(open)? + open.len();
    let len = html[start..].find("</span>").expect("the hint is closed");
    Some(&html[start..start + len])
}

fn shows_grab_cursor(html: &str) -> bool {
    html.contains("cursor: grab")
}

#[test]
fn a_page_names_the_pointer_and_the_click_its_program_reads() {
    let html = index_html(POINTER_AND_CLICK);
    assert_eq!(hint_text(&html), Some("move the pointer · click"));
    assert!(!shows_grab_cursor(&html), "no drag is read: {html}");
}

#[test]
fn a_page_names_the_drag_and_the_wheel_its_program_reads() {
    let html = index_html(DRAG_AND_WHEEL);
    assert_eq!(hint_text(&html), Some("drag to pan · scroll to zoom"));
    assert!(shows_grab_cursor(&html), "the drag is read");
}

#[test]
fn a_page_whose_program_reads_no_input_shows_no_hint() {
    for source in [CLOCK_ONLY, NO_FRAME] {
        let html = index_html(source);
        assert_eq!(hint_text(&html), None, "{source}");
        assert!(!shows_grab_cursor(&html), "{source}");
    }
}
