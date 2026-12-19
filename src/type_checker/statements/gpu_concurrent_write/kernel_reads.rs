// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! What a kernel body reads of its launch.
//!
//! Each read of a member of the `kernel` context is recorded with the axis
//! it names and where it is written: `kernel.block_dim.y` reads the block's
//! size along y alone, `kernel.thread_idx.x` the thread's place along x.
//! Narrowing a launch along one axis changes only what is read along that
//! axis, so the idle-thread warning asks per axis; and a launch narrowed
//! where a guard pins a coordinate away from zero needs each read of that
//! coordinate written as the pinned value, so the reads keep their spans.
//!
//! A member access is visited at every depth, `kernel.thread_idx.x` and its
//! object `kernel.thread_idx` both; an access with no axis counts as
//! reading every axis only where no access with an axis starts at the same
//! place, so the object of an axis read is not taken for a read of the
//! whole.

use crate::ast::expression::Expression;
use crate::ast::formatter::expression_text;
use crate::error::syntax::Span;

/// One read of a member of the `kernel` context.
#[derive(Debug, Clone)]
pub(super) struct KernelRead {
    member: String,
    axis: Option<String>,
    pub(super) span: Span,
    /// The read as the compiler renders it: `kernel.thread_idx.x`.
    pub(super) spelling: String,
}

/// Every read a kernel body makes of the `kernel` context.
#[derive(Debug, Clone, Default)]
pub(super) struct KernelReads {
    reads: Vec<KernelRead>,
}

impl KernelReads {
    /// Records `node`, which reaches the members `path` of the context.
    pub(super) fn record(&mut self, path: &[&str], node: &Expression) {
        let Some(member) = path.first() else {
            return;
        };
        self.reads.push(KernelRead {
            member: member.to_string(),
            axis: path.get(1).map(|axis| axis.to_string()),
            span: node.span,
            spelling: expression_text(node),
        });
    }

    /// Whether the body reads `kernel.<member>` along `axis`, or whole.
    pub(super) fn reads(&self, member: &str, axis: &str) -> bool {
        (self.reads.iter()).any(|read| {
            read.member == member && (read.axis.as_deref() == Some(axis) || self.reads_whole(read))
        })
    }

    /// Whether the body reads anything of `kernel.<member>`.
    pub(super) fn reads_any(&self, member: &str) -> bool {
        (self.reads.iter()).any(|read| read.member == member)
    }

    /// Each read of `kernel.<member>.<axis>`; `None` when the body reads
    /// `kernel.<member>` whole, which no rewrite of one axis reaches.
    pub(super) fn reads_along(&self, member: &str, axis: &str) -> Option<Vec<&KernelRead>> {
        let of_member = (self.reads.iter()).filter(|read| read.member == member);
        if of_member.clone().any(|read| self.reads_whole(read)) {
            return None;
        }
        Some(
            of_member
                .filter(|read| read.axis.as_deref() == Some(axis))
                .collect(),
        )
    }

    /// Whether `read` reaches its member whole: it names no axis and is not
    /// the object of a read that names one.
    fn reads_whole(&self, read: &KernelRead) -> bool {
        read.axis.is_none()
            && !(self.reads.iter()).any(|other| {
                other.member == read.member
                    && other.axis.is_some()
                    && other.span.start == read.span.start
            })
    }
}
