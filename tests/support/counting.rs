// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! An allocator that counts what each thread asks it for.
//!
//! A test or bench that includes this module has it as its allocator.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    time::{Duration, Instant},
};

#[path = "instructions.rs"]
mod instructions;

#[derive(Clone, Copy)]
struct Counts {
    allocations: u64,
    bytes: u64,
    /// Below zero in a thread that frees what another one allocated.
    live: i64,
    peak: i64,
}

thread_local! {
    static COUNTS: Cell<Counts> = const {
        Cell::new(Counts { allocations: 0, bytes: 0, live: 0, peak: 0 })
    };
}

fn count(allocated: Option<usize>, freed: usize) {
    // A thread that ends may allocate after its counts are gone.
    let _ = COUNTS.try_with(|all| {
        let mut counts = all.get();
        if let Some(size) = allocated {
            counts.allocations += 1;
            counts.bytes += size as u64;
            counts.live += size as i64;
        }
        counts.live -= freed as i64;
        counts.peak = counts.peak.max(counts.live);
        all.set(counts);
    });
}

struct Counting;

// SAFETY: every call goes on to the allocator of the system as it is.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(Some(layout.size()), 0);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        count(None, layout.size());
        unsafe { System.dealloc(memory, layout) }
    }

    unsafe fn realloc(&self, memory: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(Some(size), layout.size());
        unsafe { System.realloc(memory, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// What a piece of work took of the thread it ran on.
#[derive(Clone, Copy, Debug)]
pub struct Cost {
    pub time: Duration,
    /// Of the whole process, and 0 where nobody counts them. Asking takes about
    /// seven thousand of them.
    pub instructions: u64,
    /// A buffer that grows counts again, with its new size.
    pub allocations: u64,
    pub bytes: u64,
    /// The most bytes that were in use at a time, beyond those before it.
    pub peak: i64,
    /// The bytes in use after it, beyond those before it.
    pub kept: i64,
}

/// The start of a piece of work. Those inside each other end in the reverse
/// order.
pub struct Start {
    before: Counts,
    instructions: u64,
    at: Instant,
}

impl Start {
    pub fn now() -> Self {
        let before = COUNTS.get();
        COUNTS.set(Counts {
            peak: before.live,
            ..before
        });
        Self {
            before,
            instructions: instructions::retired().unwrap_or(0),
            at: Instant::now(),
        }
    }

    pub fn cost(self) -> Cost {
        let time = self.at.elapsed();
        let instructions = instructions::retired().unwrap_or(0) - self.instructions;
        let counts = COUNTS.get();
        COUNTS.set(Counts {
            peak: counts.peak.max(self.before.peak),
            ..counts
        });
        Cost {
            time,
            instructions,
            allocations: counts.allocations - self.before.allocations,
            bytes: counts.bytes - self.before.bytes,
            peak: counts.peak - self.before.live,
            kept: counts.live - self.before.live,
        }
    }
}
