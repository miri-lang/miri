// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Whether two threads of a launch can reach one element.
//!
//! A launch runs one thread per point of its domain: each coordinate runs
//! over a range, `start` up to `start + extent`. Two accesses to a buffer,
//! read as affine forms `f` and `g` over the coordinates, meet when some
//! thread `t` reaches through `f` the element another thread `t'` reaches
//! through `g`. A write compared with itself asks whether the write is one
//! per thread.
//!
//! The proof is a chain of strides. Ordered so each coefficient's magnitude
//! is at least the reach of every coordinate below it plus one —
//! `|a| >= sum(|a_below| * (extent_below - 1)) + 1` — the coordinates spell
//! each element in one way only, as the digits of a mixed-radix number do:
//! `y * w + x` with `x` over `0..w` is such a chain, `y * 2 + x` with `x`
//! over `0..4` is not, and an index that leaves out a coordinate whose
//! extent may exceed one is not either. Two accesses with the same
//! coefficients and a proven chain then differ by their offsets alone, and
//! the chain decides in one pass whether that difference is a distance two
//! threads can be apart. Accesses that scale the coordinates differently
//! pass only when the ranges of elements they reach are apart.
//!
//! The proof decides from numbers where they are known and from names where
//! they are not: a stride `w` is compared with a range `0..w` by name, and
//! the name `w` is known to be at least one because that range is not
//! empty. Whenever the numbers are known, two threads that meet are found
//! and named.
//!
//! A coordinate of a `gpu fn` (`kernel.global_idx.x`) runs over a range the
//! launch fixes, which the kernel cannot see. Its stride is only required to
//! be nonzero here, and two accesses whose offsets differ are refused, since
//! the launch may make the threads that far apart.

use std::collections::HashMap;

use super::poly::Poly;
use super::thread_indexes::IndexForm;

/// The most threads two accesses are compared over one by one to name two
/// that meet.
const WITNESS_SEARCH_LIMIT: i128 = 1 << 16;

/// The coordinate a `gpu fn` index names to tell its threads apart.
const LAUNCH_COORDINATE: &str = "kernel.global_idx.x";

/// The most coordinates a chain is searched over; a launch has at most three
/// of its own, and a `gpu fn` names a few more.
const MAX_CHAIN_COORDINATES: usize = 8;

/// How far a coordinate runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Extent {
    /// From a range the source writes; a name where the bound is not a
    /// number.
    Ranged { start: Poly, extent: Poly },
    /// Fixed by the launch of a `gpu fn`, which the kernel cannot see.
    Launch,
}

/// One coordinate of a launch and how far it runs.
#[derive(Debug, Clone)]
pub(super) struct Coordinate {
    pub(super) name: String,
    pub(super) extent: Extent,
}

/// Two threads that reach one element, each named by its coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Witness {
    pub(super) first: Vec<(String, i128)>,
    pub(super) second: Vec<(String, i128)>,
    pub(super) element: i128,
}

/// Why two accesses could not be proven apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Doubt {
    /// The index leaves out a coordinate whose range may hold more than one
    /// value, so threads apart in it alone reach one element.
    MissingCoordinate(String),
    /// A coordinate's stride is not proven at least as large as the reach of
    /// the coordinates below it.
    ShortStride {
        coordinate: String,
        stride: Poly,
        needed: Poly,
    },
    /// The two indexes differ by an offset threads can be apart by.
    Offset(Poly),
    /// The two indexes scale the coordinates differently.
    Shape,
}

/// What comparing two accesses decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Meeting {
    /// No two threads reach one element through them.
    Never,
    /// These two threads reach one element.
    At(Witness),
    /// No proof that they are apart, and no two threads named.
    Unproven(Doubt),
}

/// One coordinate in a proven chain, with how its coefficient scales.
#[derive(Debug, Clone)]
struct Link<'d> {
    coordinate: &'d Coordinate,
    /// The coefficient's sign, `1` or `-1`.
    sign: i128,
    /// The coefficient's magnitude, proven at least one.
    magnitude: Poly,
}

/// The coordinates of a launch and what their ranges let the proof assume.
#[derive(Debug, Clone, Default)]
pub(super) struct LaunchDomain {
    coordinates: Vec<Coordinate>,
    /// The least value of each name a range's extent spells (`w` in `0..w`
    /// is at least one, since the launch is not empty).
    bounds: HashMap<String, i128>,
    /// Whether the launch fixes coordinates the kernel cannot list: a
    /// `gpu fn`'s, of which an index uses those it names.
    is_launched: bool,
}

impl LaunchDomain {
    /// The domain of a launch over `coordinates`.
    pub(super) fn new(coordinates: Vec<Coordinate>) -> Self {
        let mut bounds: HashMap<String, i128> = HashMap::new();
        for coordinate in &coordinates {
            let Extent::Ranged { extent, .. } = &coordinate.extent else {
                continue;
            };
            if let Some((name, constant)) = extent.as_symbol_plus_constant() {
                let least = 1 - constant;
                let entry = bounds.entry(name.to_string()).or_insert(least);
                *entry = (*entry).max(least);
            }
        }
        LaunchDomain {
            coordinates,
            bounds,
            is_launched: false,
        }
    }

    /// The domain of a `gpu fn`, whose coordinates and ranges its launch
    /// fixes: an index meets another only through the coordinates it names.
    pub(super) fn launched() -> Self {
        LaunchDomain {
            is_launched: true,
            ..LaunchDomain::default()
        }
    }

    /// Whether the launch runs at most one thread, so no access can meet
    /// another thread's whatever its index.
    pub(super) fn runs_one_thread(&self) -> bool {
        !self.is_launched
            && (self.coordinates.iter()).all(|c| c.extent_number().is_some_and(|n| n <= 1))
    }

    /// Whether some thread reaches through `first` an element another
    /// thread reaches through `second`.
    pub(super) fn meet(&self, first: &IndexForm, second: &IndexForm) -> Meeting {
        let coordinates = self.coordinates_of(first, second);
        if coordinates
            .iter()
            .any(|c| c.extent_number().is_some_and(|n| n <= 0))
        {
            return Meeting::Never;
        }
        if coordinates.iter().all(|c| c.extent_number() == Some(1)) {
            return if self.is_launched {
                Meeting::Unproven(Doubt::MissingCoordinate(LAUNCH_COORDINATE.to_string()))
            } else {
                Meeting::Never
            };
        }
        let proof = if first.terms() == second.terms() {
            self.same_shape(first, second, &coordinates)
        } else if reaches_apart(first, second, &coordinates) {
            Ok(())
        } else {
            Err(Doubt::Shape)
        };
        match proof {
            Ok(()) => Meeting::Never,
            Err(Doubt::Offset(offset)) => (self.distance_witness(first, &offset, &coordinates))
                .map_or(Meeting::Unproven(Doubt::Offset(offset)), Meeting::At),
            Err(doubt) => (search_witness(first, second, &coordinates))
                .map_or(Meeting::Unproven(doubt), Meeting::At),
        }
    }

    /// Every coordinate of the domain, and every launch coordinate either
    /// form uses.
    fn coordinates_of(&self, first: &IndexForm, second: &IndexForm) -> Vec<Coordinate> {
        let mut coordinates = self.coordinates.clone();
        for name in first.terms().keys().chain(second.terms().keys()) {
            if !coordinates
                .iter()
                .any(|coordinate| &coordinate.name == name)
            {
                coordinates.push(Coordinate {
                    name: name.clone(),
                    extent: Extent::Launch,
                });
            }
        }
        coordinates
    }

    /// Two accesses scaling every coordinate alike meet only when the
    /// coordinates spell each element once and the offsets differ by a
    /// distance two threads can be apart.
    fn same_shape(
        &self,
        first: &IndexForm,
        second: &IndexForm,
        coordinates: &[Coordinate],
    ) -> Result<(), Doubt> {
        let chain = self.chain(first, coordinates)?;
        let offset = (second.offset().plus(first.offset(), -1)).ok_or(Doubt::Shape)?;
        if offset.is_zero() {
            return Ok(());
        }
        match distances_apart(&chain, &offset) {
            Some(None) => Ok(()),
            Some(Some(_)) | None => Err(Doubt::Offset(offset)),
        }
    }

    /// The coordinates of `form` that can vary, ordered so each stride
    /// covers the reach of those below it, each with its coefficient's sign
    /// and magnitude.
    fn chain<'d>(
        &self,
        form: &IndexForm,
        coordinates: &'d [Coordinate],
    ) -> Result<Vec<Link<'d>>, Doubt> {
        let varying: Vec<&Coordinate> = (coordinates.iter())
            .filter(|coordinate| coordinate.extent_number() != Some(1))
            .collect();
        if varying.len() > MAX_CHAIN_COORDINATES {
            return Err(Doubt::Shape);
        }
        let mut links = Vec::with_capacity(varying.len());
        if self.extend_chain(form, &varying, &Poly::default(), &mut links) {
            return Ok(links);
        }
        Err(self.chain_doubt(form, &varying))
    }

    /// Extends `links` with every coordinate of `remaining`, each clearing
    /// `reach`, the span the coordinates already linked cover; `false` when
    /// no order does.
    fn extend_chain<'d>(
        &self,
        form: &IndexForm,
        remaining: &[&'d Coordinate],
        reach: &Poly,
        links: &mut Vec<Link<'d>>,
    ) -> bool {
        if remaining.is_empty() {
            return true;
        }
        for (position, coordinate) in remaining.iter().enumerate() {
            let Some((link, next_reach)) = self.link(form, coordinate, reach) else {
                continue;
            };
            let mut rest = remaining.to_vec();
            rest.remove(position);
            links.push(link);
            if self.extend_chain(form, &rest, &next_reach, links) {
                return true;
            }
            links.pop();
        }
        false
    }

    /// `coordinate` as the next link above `reach`, when its stride is
    /// proven to clear it, with the reach once it is linked. A launch
    /// coordinate needs only a stride of at least one: the launch fixes how
    /// far it runs.
    fn link<'d>(
        &self,
        form: &IndexForm,
        coordinate: &'d Coordinate,
        reach: &Poly,
    ) -> Option<(Link<'d>, Poly)> {
        let coefficient = form.coefficient(&coordinate.name);
        let floor = match coordinate.extent {
            Extent::Ranged { .. } => reach.plus(&Poly::constant(1), 1)?,
            Extent::Launch => Poly::constant(1),
        };
        let (sign, magnitude) = [1, -1].into_iter().find_map(|sign| {
            let magnitude = coefficient.times(&Poly::constant(sign))?;
            let margin = magnitude.plus(&floor, -1)?;
            (margin.lower_bound(&self.bounds)? >= 0).then_some((sign, magnitude))
        })?;
        let next_reach = match &coordinate.extent {
            Extent::Ranged { extent, .. } => {
                let span = extent.plus(&Poly::constant(1), -1)?;
                reach.plus(&magnitude.times(&span)?, 1)?
            }
            Extent::Launch => reach.clone(),
        };
        let link = Link {
            coordinate,
            sign,
            magnitude,
        };
        Some((link, next_reach))
    }

    /// Why no order of `varying` makes a chain: a coordinate the index
    /// leaves out, else the coordinate with the stride too short to clear
    /// the coordinates below it.
    fn chain_doubt(&self, form: &IndexForm, varying: &[&Coordinate]) -> Doubt {
        let missing =
            (varying.iter()).find(|coordinate| form.coefficient(&coordinate.name).is_zero());
        if let Some(coordinate) = missing {
            return Doubt::MissingCoordinate(coordinate.name.clone());
        }
        let mut links = Vec::new();
        let mut reach = Poly::default();
        let mut remaining: Vec<&Coordinate> = varying.to_vec();
        while let Some(position) =
            (remaining.iter()).position(|coordinate| self.link(form, coordinate, &reach).is_some())
        {
            let coordinate = remaining.remove(position);
            if let Some((link, next_reach)) = self.link(form, coordinate, &reach) {
                links.push(link);
                reach = next_reach;
            }
        }
        let Some(coordinate) = remaining.first() else {
            return Doubt::Shape;
        };
        Doubt::ShortStride {
            coordinate: coordinate.name.clone(),
            stride: form.coefficient(&coordinate.name),
            needed: reach.plus(&Poly::constant(1), 1).unwrap_or_default(),
        }
    }

    /// Two threads `offset` apart through `form` when the chain finds them
    /// and every number is known.
    fn distance_witness(
        &self,
        form: &IndexForm,
        offset: &Poly,
        coordinates: &[Coordinate],
    ) -> Option<Witness> {
        let chain = self.chain(form, coordinates).ok()?;
        let distances = distances_apart(&chain, offset)??;
        let mut first = Vec::new();
        let mut second = Vec::new();
        for coordinate in coordinates {
            let Extent::Ranged { start, .. } = &coordinate.extent else {
                return None;
            };
            let distance = (chain.iter().zip(&distances))
                .find(|(link, _)| link.coordinate.name == coordinate.name)
                .map_or(0, |(_, distance)| *distance);
            let base = start.as_constant()?.checked_add(0.max(-distance))?;
            first.push((coordinate.name.clone(), base.checked_add(distance)?));
            second.push((coordinate.name.clone(), base));
        }
        let element = evaluate(form, &first)?;
        Some(Witness {
            first,
            second,
            element,
        })
    }
}

impl Coordinate {
    /// How many values the coordinate runs over, when that is a number.
    fn extent_number(&self) -> Option<i128> {
        match &self.extent {
            Extent::Ranged { extent, .. } => extent.as_constant(),
            Extent::Launch => None,
        }
    }

    /// Where the coordinate starts and how far it runs, when both are
    /// numbers.
    fn numbers(&self) -> Option<(i128, i128)> {
        match &self.extent {
            Extent::Ranged { start, extent } => Some((start.as_constant()?, extent.as_constant()?)),
            Extent::Launch => None,
        }
    }
}

/// How far apart, link by link, two threads are whose elements through
/// `chain` differ by `offset`: `Some(None)` when no two threads are,
/// `Some(Some(..))` with the distances when two are, `None` when a number is
/// not known.
fn distances_apart(chain: &[Link<'_>], offset: &Poly) -> Option<Option<Vec<i128>>> {
    let offset = offset.as_constant()?;
    let numbers: Vec<(i128, Option<i128>)> = (chain.iter())
        .map(|link| {
            let coefficient = link.sign.checked_mul(link.magnitude.as_constant()?)?;
            Some((coefficient, link.coordinate.extent_number()))
        })
        .collect::<Option<_>>()?;
    let mut distances = vec![0; numbers.len()];
    let found = split_offset(&numbers, offset, &mut distances)?;
    Some(found.then_some(distances))
}

/// Writes into `distances` how far apart, coordinate by coordinate, two
/// threads must be for their elements through `numbers` (each link's
/// coefficient and extent, lowest stride first, an extent `None` where it
/// is no number) to differ by `rest`; `Some(false)` when no two threads are,
/// `None` when that turns on an extent that is no number, or on overflow.
/// The top link is tried at each of the distances that leave a remainder
/// the links below can cover; its own extent, when no number, bounds none.
fn split_offset(
    numbers: &[(i128, Option<i128>)],
    rest: i128,
    distances: &mut [i128],
) -> Option<bool> {
    let Some(((coefficient, extent), below)) = numbers.split_last() else {
        return Some(rest == 0);
    };
    let mut reach: i128 = 0;
    for (c, e) in below {
        reach = reach.checked_add(c.checked_abs()?.checked_mul(e.as_ref()?.checked_sub(1)?)?)?;
    }
    let quotient = rest.div_euclid(*coefficient);
    for distance in [quotient, quotient.checked_add(1)?, quotient.checked_sub(1)?] {
        let remainder = rest.checked_sub(distance.checked_mul(*coefficient)?)?;
        let too_far = extent.is_some_and(|extent| distance.abs() > extent - 1);
        if remainder.checked_abs()? > reach || too_far {
            continue;
        }
        let last = distances.len() - 1;
        distances[last] = distance;
        if split_offset(below, remainder, &mut distances[..last])? {
            return Some(true);
        }
    }
    Some(false)
}

/// Two threads that meet, found by trying every thread when the launch is
/// small and every number is known.
///
/// TODO: past `WITNESS_SEARCH_LIMIT` threads a write refused for a short
/// stride names no threads, though its numbers are known
/// (`out[y * 999 + x]` over `0..1000, 0..1000`). One thread steps the
/// short coordinate by one and the other spells the stride with the
/// coordinates below it, the split `split_offset` already makes; the
/// witness should be built from that split.
fn search_witness(
    first: &IndexForm,
    second: &IndexForm,
    coordinates: &[Coordinate],
) -> Option<Witness> {
    let ranges: Vec<(String, i128, i128)> = (coordinates.iter())
        .map(|c| {
            c.numbers()
                .map(|(start, extent)| (c.name.clone(), start, extent))
        })
        .collect::<Option<_>>()?;
    let threads = (ranges.iter()).try_fold(1i128, |count, (_, _, e)| count.checked_mul(*e))?;
    if threads > WITNESS_SEARCH_LIMIT {
        return None;
    }
    let all = enumerate_threads(&ranges)?;
    let mut reached: HashMap<i128, Vec<usize>> = HashMap::new();
    for (index, thread) in all.iter().enumerate() {
        let threads = reached.entry(evaluate(first, thread)?).or_default();
        if threads.len() < 2 {
            threads.push(index);
        }
    }
    for (index, thread) in all.iter().enumerate() {
        let element = evaluate(second, thread)?;
        let other = (reached.get(&element).into_iter().flatten()).find(|&&other| other != index);
        if let Some(&other) = other {
            return Some(Witness {
                first: all[other].clone(),
                second: thread.clone(),
                element,
            });
        }
    }
    None
}

/// Whether every element one access reaches lies apart from every element
/// the other reaches, the numbers being known.
fn reaches_apart(first: &IndexForm, second: &IndexForm, coordinates: &[Coordinate]) -> bool {
    match (
        reached_span(first, coordinates),
        reached_span(second, coordinates),
    ) {
        (Some((first_low, first_high)), Some((second_low, second_high))) => {
            first_high < second_low || second_high < first_low
        }
        (Some(_), None) | (None, Some(_)) | (None, None) => false,
    }
}

/// The least and the greatest element `form` reaches over `coordinates`,
/// the numbers being known.
fn reached_span(form: &IndexForm, coordinates: &[Coordinate]) -> Option<(i128, i128)> {
    let mut least = form.offset().as_constant()?;
    let mut most = least;
    for coordinate in coordinates {
        let coefficient = form.coefficient(&coordinate.name).as_constant()?;
        if coefficient == 0 {
            continue;
        }
        let (start, extent) = coordinate.numbers()?;
        let low = coefficient.checked_mul(start)?;
        let high = coefficient.checked_mul(start.checked_add(extent.checked_sub(1)?)?)?;
        least = least.checked_add(low.min(high))?;
        most = most.checked_add(low.max(high))?;
    }
    Some((least, most))
}

/// Every thread of the ranges, each named by its coordinates; `None` on
/// overflow.
fn enumerate_threads(ranges: &[(String, i128, i128)]) -> Option<Vec<Vec<(String, i128)>>> {
    let mut threads: Vec<Vec<(String, i128)>> = vec![Vec::new()];
    for (name, start, extent) in ranges {
        let mut next = Vec::new();
        for thread in &threads {
            for step in 0..*extent {
                let mut extended = thread.clone();
                extended.push((name.clone(), start.checked_add(step)?));
                next.push(extended);
            }
        }
        threads = next;
    }
    Some(threads)
}

/// The element `form` reaches from `thread`, every number being known.
fn evaluate(form: &IndexForm, thread: &[(String, i128)]) -> Option<i128> {
    let mut element = form.offset().as_constant()?;
    for (name, coefficient) in form.terms() {
        let value = thread.iter().find(|(coordinate, _)| coordinate == name)?.1;
        element = element.checked_add(coefficient.as_constant()?.checked_mul(value)?)?;
    }
    Some(element)
}
