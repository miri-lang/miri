// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Accesses a guard leaves to a few threads.
//!
//! Inside `if i == 0`, only the threads whose coordinates satisfy the
//! guard's equations reach an access (`thread_indexes::Derivations::pins_of`).
//! An equation pins a coordinate when it leaves it one value: `i == 0` pins
//! `i` at zero, and an equation whose coordinates form a chain
//! (`kernel.global_idx.x == 0`, `block_idx.x * block_dim.x + thread_idx.x`
//! over a block of known width) pins each of them, at a value the proof may
//! not know. Each access is then compared over the launch domain narrowed by
//! its own guards, a pinned coordinate running over its one value: a write
//! every coordinate of whose launch is pinned is made by one thread and
//! races nobody alone.
//!
//! Two accesses under the same guards are compared as any two are, over the
//! narrowed domain. Under different guards each side keeps its own threads.
//! A side one thread makes, beside a side every thread of which reaches its
//! own element and whose guards that thread passes too, meets only itself
//! when the other side reaches its element from that thread: `if i == 0:
//! out[0] = v` beside `out[i] = w` writes element 0 from thread 0 alone.
//! Otherwise the two are apart when the ranges of elements they reach are,
//! or when trying every thread of each finds no two that meet; where the
//! numbers are not known, the guards are dropped, so every thread may reach
//! both, and what that proves still holds.

use std::collections::HashMap;

use super::launch_domain::{search_between, spans_apart, Doubt, LaunchDomain, Meeting};
use super::poly::Poly;
use super::thread_indexes::IndexForm;

/// What marks a coordinate a pin leaves at a value the proof does not know.
const UNKNOWN_PIN: &str = "@pinned";

/// An index form and the pins of the guards around it.
type GuardedForm<'g> = (&'g IndexForm, &'g [IndexForm]);

impl LaunchDomain {
    /// Whether some thread reaches through `first` an element another
    /// thread reaches through `second`, each reached only by the threads its
    /// pins leave.
    pub(super) fn meet_guarded(&self, first: GuardedForm<'_>, second: GuardedForm<'_>) -> Meeting {
        let ((first_form, first_pins), (second_form, second_pins)) = (first, second);
        if first_pins.is_empty() && second_pins.is_empty() {
            return self.meet(first_form, second_form);
        }
        let first_domain = self.pinned(first_pins);
        if same_pins(first_pins, second_pins) {
            return first_domain.meet(first_form, second_form);
        }
        let second_domain = self.pinned(second_pins);
        if first_domain.reaches_alone(first, (&second_domain, second))
            || second_domain.reaches_alone(second, (&first_domain, first))
        {
            return Meeting::Never;
        }
        let first_coordinates = first_domain.coordinates_of(first_form, second_form);
        let second_coordinates = second_domain.coordinates_of(first_form, second_form);
        let first_side = (first_form, first_coordinates.as_slice());
        let second_side = (second_form, second_coordinates.as_slice());
        if spans_apart(first_side, second_side) {
            return Meeting::Never;
        }
        match search_between(first_side, second_side) {
            Some(Some(witness)) => Meeting::At(witness),
            Some(None) => Meeting::Never,
            None if self.meet(first_form, second_form) == Meeting::Never => Meeting::Never,
            None => Meeting::Unproven(Doubt::Guarded),
        }
    }

    /// Whether `pins` leave at most one thread of the launch.
    pub(super) fn leaves_one_thread(&self, pins: &[IndexForm]) -> bool {
        self.pinned(pins).runs_one_thread()
    }

    /// The domain with each coordinate one of `pins` leaves a single value
    /// running over that value alone: at the value where the equation names
    /// it, at each coordinate's start where the equation holds only there,
    /// else at a value the proof does not know. A pin naming a coordinate
    /// the domain does not range, or whose coordinates are not proven to
    /// spell each value once, pins nothing.
    pub(super) fn pinned(&self, pins: &[IndexForm]) -> LaunchDomain {
        let mut domain = self.clone();
        for pin in pins {
            let Some(positions) = domain.positions_of(pin) else {
                continue;
            };
            if let Some((position, value)) = solved_coordinate(pin, &positions) {
                domain.pin_coordinate(position, value);
                continue;
            }
            if domain.holds_at_starts_alone(pin) {
                for position in positions {
                    let start = domain.coordinates[position].start.clone();
                    domain.pin_coordinate(position, start);
                }
                continue;
            }
            let coordinates: Vec<_> = (positions.iter())
                .map(|position| domain.coordinates[*position].clone())
                .collect();
            if domain.chain(pin, &coordinates).is_ok() {
                for position in positions {
                    let name = format!("{}{UNKNOWN_PIN}", domain.coordinates[position].name);
                    domain.pin_coordinate(position, Poly::symbol(&name));
                }
            }
        }
        domain
    }

    /// The value the coordinate at `position` runs over alone, when it runs
    /// over one value the proof knows.
    pub(super) fn pinned_value(&self, position: usize) -> Option<&Poly> {
        let coordinate = self.coordinates.get(position)?;
        let known = !(coordinate.start.names()).any(|name| name.ends_with(UNKNOWN_PIN));
        (coordinate.extent_number() == Some(1) && known).then_some(&coordinate.start)
    }

    /// Whether `pin` is zero with every coordinate it names at its start,
    /// and nowhere else: each coefficient is at least one, or each at most
    /// minus one, so a coordinate past its start moves the value off zero
    /// one way. `kernel.global_idx.x == 0` holds at block 0, thread 0 alone.
    fn holds_at_starts_alone(&self, pin: &IndexForm) -> bool {
        let starts: HashMap<&str, &Poly> = (self.coordinates.iter())
            .map(|coordinate| (coordinate.name.as_str(), &coordinate.start))
            .collect();
        if !pin.evaluated(&starts).is_some_and(|value| value.is_zero()) {
            return false;
        }
        let at_least_one = |sign: i128| {
            (pin.terms().values()).all(|coefficient| {
                (coefficient.times(&Poly::constant(sign)))
                    .and_then(|scaled| scaled.lower_bound(&self.bounds))
                    .is_some_and(|least| least >= 1)
            })
        };
        at_least_one(1) || at_least_one(-1)
    }

    /// Where in the domain each coordinate `pin` names sits; `None` when
    /// one is not a coordinate of the domain.
    fn positions_of(&self, pin: &IndexForm) -> Option<Vec<usize>> {
        (pin.terms().keys())
            .map(|name| (self.coordinates.iter()).position(|c| &c.name == name))
            .collect()
    }

    /// Runs the coordinate at `position` over `value` alone, when it still
    /// runs over more; over nothing when `value` is a number its range does
    /// not hold, since no thread then passes the guard.
    fn pin_coordinate(&mut self, position: usize, value: Poly) {
        let coordinate = &mut self.coordinates[position];
        if coordinate.extent_number() == Some(1) {
            return;
        }
        let outside = (coordinate.numbers().zip(value.as_constant()))
            .is_some_and(|((start, extent), value)| value < start || value - start >= extent);
        coordinate.start = value;
        coordinate.extent = Poly::constant(if outside { 0 } else { 1 });
    }

    /// Whether one thread of this domain makes `own`, and `other`, over
    /// `other_domain`, reaches that thread's element from that thread
    /// alone: every thread of `other_domain` reaches its own element, the
    /// thread passes every guard of `other`, and the two indexes agree
    /// there.
    fn reaches_alone(
        &self,
        (own, own_pins): GuardedForm<'_>,
        (other_domain, (other, other_pins)): (&LaunchDomain, GuardedForm<'_>),
    ) -> bool {
        let coordinates = self.coordinates_of(own, other);
        if !(coordinates.iter()).all(|c| c.extent_number().is_some_and(|n| n <= 1)) {
            return false;
        }
        if !(other_pins.iter()).all(|pin| own_pins.contains(pin)) {
            return false;
        }
        let other_coordinates = other_domain.coordinates_of(other, own);
        if other_domain.chain(other, &other_coordinates).is_err() {
            return false;
        }
        let thread: HashMap<&str, &Poly> = (coordinates.iter())
            .map(|coordinate| (coordinate.name.as_str(), &coordinate.start))
            .collect();
        let at_thread = |form: &IndexForm| form.evaluated(&thread);
        let Some(difference) = other.clone().plus(own.clone(), -1) else {
            return false;
        };
        let Some(difference) = at_thread(&difference) else {
            return false;
        };
        difference.is_zero()
            || (own_pins.iter()).any(|pin| {
                at_thread(pin).is_some_and(|pin| {
                    pin == difference || pin.plus(&difference, 1).is_some_and(|sum| sum.is_zero())
                })
            })
    }
}

/// The coordinate a pin names alone with a coefficient of one or minus
/// one, with the value it leaves it: `i - 3 == 0` leaves `i` at `3`.
fn solved_coordinate(pin: &IndexForm, positions: &[usize]) -> Option<(usize, Poly)> {
    let [position] = positions else {
        return None;
    };
    let coefficient = pin.terms().values().next()?;
    let sign = coefficient.as_constant().filter(|c| c.abs() == 1)?;
    Some((*position, pin.offset().times(&Poly::constant(-sign))?))
}

/// Whether two accesses sit under the same equations.
fn same_pins(first: &[IndexForm], second: &[IndexForm]) -> bool {
    first.len() == second.len() && first.iter().all(|pin| second.contains(pin))
}
