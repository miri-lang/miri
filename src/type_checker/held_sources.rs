// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The file a finding held past its module's check is reported in.
//!
//! Some checks cannot decide where they look: an integer literal's bound waits
//! for the type it is written into, a write to a captured value waits for the
//! walk of every body. They hold what they found and report it once every
//! body is checked, when the module that was current while it was found is no
//! longer current. Each held finding therefore keeps the source it was found
//! in, and is reported in it.

use std::rc::Rc;

use crate::type_checker::TypeChecker;

/// The file an imported module's diagnostics point at: its path and text.
pub(crate) type SourceOverride = (String, String);

/// One shared copy of the source each held finding is reported in.
///
/// Findings are held one module at a time, so consecutive findings share the
/// copy made for the first of them. A module is known by its path, which names
/// one text for the whole check, so telling two sources apart never compares
/// their text.
#[derive(Debug, Default)]
pub struct HeldSources {
    last: Option<Rc<SourceOverride>>,
}

impl HeldSources {
    /// The shared copy of `current`, the source in effect where a finding is
    /// held; `None` for the program's own file.
    pub(crate) fn share(&mut self, current: Option<&SourceOverride>) -> Option<Rc<SourceOverride>> {
        let current = current?;
        let is_last = self.last.as_ref().is_some_and(|last| last.0 == current.0);
        if !is_last {
            self.last = Some(Rc::new(current.clone()));
        }
        self.last.clone()
    }
}

impl TypeChecker {
    /// Runs `report` with `source` as the file its diagnostics name, then puts
    /// back the file that was current.
    pub(crate) fn report_in_source(
        &mut self,
        source: Option<&SourceOverride>,
        report: impl FnOnce(&mut Self),
    ) {
        let previous =
            std::mem::replace(&mut self.modules.current_source_override, source.cloned());
        report(self);
        self.modules.current_source_override = previous;
    }
}
