// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The assertions the compiler lowers in place rather than calling.
//!
//! An assertion is a declaration made `intrinsic` and carrying one of the
//! names below; the declaration decides, not the module holding it. The type
//! checker reads this to record what a failing assertion runs to show its
//! values, and lowering reads it to build the assertion.

/// An assertion the compiler lowers in place rather than calling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestingIntrinsic {
    Assert,
    AssertEq,
    AssertNe,
    AssertPanics,
}

impl TestingIntrinsic {
    /// The assertion an intrinsic declaration named `name` stands for.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "assert" => Some(TestingIntrinsic::Assert),
            "assert_eq" => Some(TestingIntrinsic::AssertEq),
            "assert_ne" => Some(TestingIntrinsic::AssertNe),
            "assert_panics" => Some(TestingIntrinsic::AssertPanics),
            _ => None,
        }
    }

    /// Whether this assertion compares its two values with `==`, so a value
    /// `==` refuses is refused by it too.
    pub fn compares_with_equality(self) -> bool {
        match self {
            TestingIntrinsic::AssertEq | TestingIntrinsic::AssertNe => true,
            TestingIntrinsic::Assert | TestingIntrinsic::AssertPanics => false,
        }
    }

    /// Whether a failure of this assertion shows the values it compared.
    pub fn shows_compared_values(self) -> bool {
        match self {
            TestingIntrinsic::AssertEq | TestingIntrinsic::AssertNe => true,
            TestingIntrinsic::Assert | TestingIntrinsic::AssertPanics => false,
        }
    }
}
