// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The gestures the dev-preview page names under its canvas.
//!
//! A frame pass that reads `frame` binds every frame input as one uniform
//! parameter, in [`FRAME_INPUT_FIELDS`] order: the same layout the manifest's
//! `inputs` describes. The page names a gesture only when some pass reads a
//! field that gesture drives, so a program that follows the pointer is not
//! told to drag and zoom, and one that reads no input shows no hint.

use crate::ast::types::FRAME_INPUT_FIELDS;
use crate::mir::place::PlaceContext;
use crate::mir::visitor::Visitor;
use crate::mir::{BasicBlock, Body, Local, StorageClass};
use std::collections::{BTreeSet, HashSet};

/// A gesture the page can name, in the order the hint lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Gesture {
    Drag,
    Scroll,
    Point,
    /// The button held down, read alone; a drag holds it too.
    Press,
    Click,
    DoubleClick,
}

impl Gesture {
    fn hint(self) -> &'static str {
        match self {
            Gesture::Drag => "drag to pan",
            Gesture::Scroll => "scroll to zoom",
            Gesture::Point => "move the pointer",
            Gesture::Press | Gesture::Click => "click",
            Gesture::DoubleClick => "double-click",
        }
    }
}

/// The gesture each frame input field answers to; `None` for the fields the
/// clock drives.
const FIELD_GESTURES: &[(&str, Option<Gesture>)] = &[
    ("time", None),
    ("dt", None),
    ("index", None),
    ("mouse_x", Some(Gesture::Point)),
    ("mouse_y", Some(Gesture::Point)),
    ("mouse_down", Some(Gesture::Press)),
    ("drag_dx", Some(Gesture::Drag)),
    ("drag_dy", Some(Gesture::Drag)),
    ("wheel", Some(Gesture::Scroll)),
    ("clicked", Some(Gesture::Click)),
    ("double_clicked", Some(Gesture::DoubleClick)),
    ("move_x", Some(Gesture::Point)),
    ("move_y", Some(Gesture::Point)),
    ("hovering", Some(Gesture::Point)),
];

fn gesture_of_field(name: &str) -> Option<Gesture> {
    FIELD_GESTURES
        .iter()
        .find(|(field, _)| *field == name)
        .and_then(|&(_, gesture)| gesture)
}

/// The gestures a program's frame passes react to.
#[derive(Debug, Default)]
pub(super) struct PageHint {
    gestures: BTreeSet<Gesture>,
}

impl PageHint {
    /// Collects the gestures behind every frame input field `kernels` read.
    pub(super) fn of_kernels<'a>(kernels: impl IntoIterator<Item = &'a Body>) -> Self {
        let gestures = kernels
            .into_iter()
            .flat_map(read_frame_fields)
            .filter_map(gesture_of_field)
            .collect();
        PageHint { gestures }
    }

    /// The hint element, or nothing when the program reads no input.
    pub(super) fn element(&self) -> String {
        if self.gestures.is_empty() {
            return String::new();
        }
        let text: Vec<&str> = self
            .gestures
            .iter()
            .filter(|&&gesture| !self.is_named_by_another(gesture))
            .map(|gesture| gesture.hint())
            .collect();
        format!(r#"<span class="hint">{}</span>"#, text.join(" · "))
    }

    /// Whether another gesture the page names already tells the reader about
    /// `gesture`: a held button is part of a drag, and is a click when the
    /// program reads the click as well.
    fn is_named_by_another(&self, gesture: Gesture) -> bool {
        gesture == Gesture::Press
            && (self.gestures.contains(&Gesture::Drag) || self.gestures.contains(&Gesture::Click))
    }

    /// The canvas cursor rules: a grabbing hand only for a program that reads
    /// the drag.
    pub(super) fn cursor_css(&self) -> &'static str {
        if self.gestures.contains(&Gesture::Drag) {
            "\n        .frame canvas { cursor: grab; }\n        .frame canvas:active { cursor: grabbing; }"
        } else {
            ""
        }
    }
}

/// The names of the frame input fields `body` reads: none unless it is a frame
/// pass that binds the frame inputs.
fn read_frame_fields(body: &Body) -> Vec<&'static str> {
    if super::written_frame_inputs(body) == 0 {
        return Vec::new();
    }
    let mut reads = LocalReads::default();
    reads.visit_body(body);
    frame_input_params(body)
        .zip(FRAME_INPUT_FIELDS)
        .filter(|(local, _)| reads.locals.contains(local))
        .map(|(_, field)| field.name)
        .collect()
}

/// The frame input parameters of a frame pass, in field order: its uniform
/// parameters other than a launch uniform. A web bundle refuses every other
/// scalar input, so these are exactly the fields the `_inputs` uniform packs.
fn frame_input_params(body: &Body) -> impl Iterator<Item = Local> + '_ {
    body.local_decls
        .iter()
        .enumerate()
        .skip(1)
        .take(body.arg_count)
        .filter(|(_, decl)| {
            decl.storage_class == StorageClass::UniformBuffer && decl.launch_uniform.is_none()
        })
        .map(|(idx, _)| Local(idx))
}

/// Every local a body reads.
#[derive(Default)]
struct LocalReads {
    locals: HashSet<Local>,
}

impl Visitor for LocalReads {
    fn visit_local(&mut self, local: Local, context: PlaceContext, _location: BasicBlock) {
        if context == PlaceContext::NonMutatingUse {
            self.locals.insert(local);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_frame_input_field_has_a_gesture_entry() {
        for field in FRAME_INPUT_FIELDS {
            assert!(
                FIELD_GESTURES.iter().any(|(name, _)| *name == field.name),
                "frame input `{}` is missing from FIELD_GESTURES",
                field.name
            );
        }
    }

    #[test]
    fn gestures_are_named_in_order_and_once() {
        let hint = PageHint {
            gestures: [
                "clicked", "wheel", "mouse_x", "drag_dx", "drag_dy", "mouse_y",
            ]
            .into_iter()
            .filter_map(gesture_of_field)
            .collect(),
        };
        assert_eq!(
            hint.element(),
            r#"<span class="hint">drag to pan · scroll to zoom · move the pointer · click</span>"#
        );
    }

    #[test]
    fn a_held_button_is_named_only_without_a_drag_or_a_click() {
        let named = |fields: &[&str]| {
            PageHint {
                gestures: fields
                    .iter()
                    .copied()
                    .filter_map(gesture_of_field)
                    .collect(),
            }
            .element()
        };
        assert_eq!(named(&["mouse_down"]), r#"<span class="hint">click</span>"#);
        assert_eq!(
            named(&["mouse_down", "clicked"]),
            r#"<span class="hint">click</span>"#
        );
        assert_eq!(
            named(&["mouse_down", "drag_dx"]),
            r#"<span class="hint">drag to pan</span>"#
        );
    }

    #[test]
    fn no_read_input_means_no_hint_and_no_grab() {
        let hint = PageHint::default();
        assert_eq!(hint.element(), "");
        assert_eq!(hint.cursor_css(), "");
    }
}
