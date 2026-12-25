// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The number of instructions that this process has run, which does not depend on
//! what else the machine does.

/// Only macOS tells it to any program.
#[cfg(target_os = "macos")]
pub fn retired() -> Option<u64> {
    /// `RUSAGE_INFO_V4`, which is an id and then only numbers.
    const FLAVOR: i32 = 4;
    const NUMBERS: usize = 35;
    const INSTRUCTIONS: usize = 29;

    #[repr(C)]
    struct Usage {
        id: [u8; 16],
        numbers: [u64; NUMBERS],
    }

    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, usage: *mut Usage) -> i32;
    }

    let mut usage = Usage {
        id: [0; 16],
        numbers: [0; NUMBERS],
    };
    let pid = std::process::id().try_into().ok()?;
    // SAFETY: the structure of this flavor is as large as `Usage`.
    let result = unsafe { proc_pid_rusage(pid, FLAVOR, &raw mut usage) };
    (result == 0).then_some(usage.numbers[INSTRUCTIONS])
}

#[cfg(not(target_os = "macos"))]
pub fn retired() -> Option<u64> {
    None
}
