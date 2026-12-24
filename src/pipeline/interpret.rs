// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `miri run --interp`: the program's bodies run in the reference
//! interpreter instead of being compiled, its runtime calls made into the
//! runtime library loaded as a dynamic library.

use super::link::runtime_dynamic_library;
use super::*;
use crate::codegen::cranelift::runtime_shim::RuntimeShim;
use crate::mir::interpret::{Machine, RuntimeCalls, Trap};

/// How an interpreted run ended.
#[derive(Debug)]
pub enum InterpretedRun {
    /// `main` returned `code`, leaving `leaked_blocks` aggregate blocks the
    /// interpreter allocated unreleased.
    Exited { code: i32, leaked_blocks: usize },
    /// A step trapped, or reached a form the interpreter does not run.
    Trapped(Trap),
}

impl Pipeline {
    /// Compiles `source` to MIR as `run` does, verifying it when asked, and
    /// runs its `main` in the reference interpreter with `program_args` as
    /// its arguments. The program's output goes straight to this process's
    /// stdout and stderr.
    pub fn interpret(
        &self,
        source: &str,
        program_args: &[String],
    ) -> Result<InterpretedRun, CompilerError> {
        let (mut pipeline_result, notices) = self.frontend_script_reported(source)?;
        self.print_notices(source, &notices);
        pipeline_result.type_checker.entry_source = Some(std::rc::Rc::from(source));
        pipeline_result.type_checker.entry_source_path = self.source_path().map(std::rc::Rc::from);
        let (bodies, facts) = self.lower_to_mir(&mut pipeline_result, false)?;
        let mut lowered = MirProgram { bodies, facts };
        // The interpreter runs the bodies a backend receives: an element
        // travels to the runtime as its address and byte count, spelled in
        // MIR, so both engines make each call the same way.
        let before_abi = self.verify_mode().map(|_| lowered.bodies.clone());
        Self::spell_runtime_abi(&mut lowered)?;
        if let Some(mode) = self.verify_mode() {
            Self::verify_backend_bodies(&pipeline_result, &lowered, before_abi.as_deref(), &mode)?;
        }
        // The facts codegen writes vtables from, so a call through a trait or
        // a base class reaches the body a compiled vtable slot would.
        let dispatch = settled_type_facts(&pipeline_result, &lowered.bodies)?;
        let library = runtime_dynamic_library(&RuntimeKind::Core)?;
        let mut shim = RuntimeShim::load(&library).map_err(CompilerError::Codegen)?;
        // The program's arguments, not the compiler's: the runtime reads its
        // own process's command line unless told otherwise first.
        let joined: Vec<u8> = (program_args.iter())
            .flat_map(|arg| arg.bytes().chain([0]))
            .collect();
        let words = [joined.as_ptr() as u64, joined.len() as u64];
        (shim.call_words(crate::runtime_fns::rt::ARGS_SET, &words, true))
            .map_err(CompilerError::Codegen)?;
        let mut machine = Machine::new(&lowered.bodies, u64::MAX)
            .with_runtime(Box::new(shim))
            .with_dispatch(&dispatch);
        let outcome = machine.run("main", Vec::new());
        Ok(match outcome {
            Ok(value) => InterpretedRun::Exited {
                code: value.integer().map_or(0, |code| code as i32),
                leaked_blocks: machine.leaked_blocks(),
            },
            Err(trap) => InterpretedRun::Trapped(trap),
        })
    }

    /// Ends this process the way a compiled program's return from `main`
    /// does: through the runtime library's shutdown routine, with `status`.
    /// Loading the library again reaches the copy the run used, so its
    /// reports cover the run. Returns only when the routine cannot be
    /// reached.
    pub fn end_interpreted_run(status: i32) -> CompilerError {
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        let ended = runtime_dynamic_library(&RuntimeKind::Core)
            .and_then(|library| RuntimeShim::load(&library).map_err(CompilerError::Codegen))
            .and_then(|mut shim| {
                let words = [i64::from(status) as u64];
                (shim.call_words(crate::runtime_fns::rt::SHUTDOWN, &words, false))
                    .map_err(CompilerError::Codegen)
            });
        match ended {
            Err(error) => error,
            Ok(_) => CompilerError::Codegen("the runtime's shutdown routine returned".to_string()),
        }
    }
}
