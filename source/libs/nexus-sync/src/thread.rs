// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Starting a thread of the process and joining it (TASK-0366 P1, RFC-0124 §4) — as
//! any Rust program does: a closure in, its value out at the join. On the device the kernel
//! makes the stack (a guard page below it, pages committed where they are touched) and takes
//! it back at the join; on the host the standard library's threads stand in.
//!
//! A thread shares the process's memory, capabilities and identity (ADR-0105). A panic on any
//! thread ends the process, so a join never reports one.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests.rs` (spawn, join, the value comes back); `SELFTEST: thread lib ok`

use alloc::boxed::Box;
use alloc::sync::Arc;

use crate::mutex::Mutex;
use crate::park;

/// The stack a thread gets unless it asks: its pages cost memory only where they are touched.
pub const DEFAULT_STACK_BYTES: usize = 256 * 1024;

/// A thread could not be started or joined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadError {
    /// The system refused the thread: its stack's size, or no record left for it.
    Spawn,
    /// The thread could not be joined (it is not this process's, or was joined already).
    Join,
}

/// The id of the calling thread: non-zero, the thread's own for its life.
#[must_use]
pub fn current_id() -> u32 {
    park::thread_id()
}

/// A started thread: [`JoinHandle::join`] waits for its end and returns its closure's value.
pub struct JoinHandle<T> {
    value: Arc<Mutex<Option<T>>>,
    thread: sys::Thread,
}

/// Starts a thread running `f` on a stack of [`DEFAULT_STACK_BYTES`].
pub fn spawn<F, T>(f: F) -> Result<JoinHandle<T>, ThreadError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    spawn_with_stack(DEFAULT_STACK_BYTES, f)
}

/// Starts a thread running `f` on a stack of `stack_bytes`.
pub fn spawn_with_stack<F, T>(stack_bytes: usize, f: F) -> Result<JoinHandle<T>, ThreadError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let value = Arc::new(Mutex::new(None));
    let slot = value.clone();
    let body: Box<dyn FnOnce() + Send> = Box::new(move || {
        let out = f();
        *slot.lock() = Some(out);
    });
    let thread = sys::start(stack_bytes, body)?;
    Ok(JoinHandle { value, thread })
}

impl<T> JoinHandle<T> {
    /// Waits for the thread's end and returns what its closure returned.
    pub fn join(self) -> Result<T, ThreadError> {
        sys::join(self.thread)?;
        let out = self.value.lock().take();
        out.ok_or(ThreadError::Join)
    }
}

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod sys {
    use alloc::boxed::Box;

    use super::ThreadError;

    pub(super) type Thread = u32;
    type Body = Box<dyn FnOnce() + Send>;

    extern "C" fn entry(arg: usize) {
        // SAFETY: `arg` is the `Box<Body>` leaked by `start` for exactly this thread.
        let body = unsafe { Box::from_raw(arg as *mut Body) };
        body();
    }

    pub(super) fn start(stack_bytes: usize, body: Body) -> Result<Thread, ThreadError> {
        let arg = Box::into_raw(Box::new(body));
        nexus_abi::thread::spawn(entry, arg as usize, stack_bytes).map_err(|_| {
            // SAFETY: no thread was started: the box is still this caller's.
            drop(unsafe { Box::from_raw(arg) });
            ThreadError::Spawn
        })
    }

    pub(super) fn join(thread: Thread) -> Result<(), ThreadError> {
        match nexus_abi::wait(thread as i32) {
            Ok((id, _status)) if id == thread => Ok(()),
            _ => Err(ThreadError::Join),
        }
    }
}

#[cfg(not(all(nexus_env = "os", target_arch = "riscv64", target_os = "none")))]
mod sys {
    use alloc::boxed::Box;

    use super::ThreadError;

    pub(super) type Thread = std::thread::JoinHandle<()>;

    pub(super) fn start(
        stack_bytes: usize,
        body: Box<dyn FnOnce() + Send>,
    ) -> Result<Thread, ThreadError> {
        std::thread::Builder::new()
            .stack_size(stack_bytes)
            .spawn(body)
            .map_err(|_| ThreadError::Spawn)
    }

    pub(super) fn join(thread: Thread) -> Result<(), ThreadError> {
        thread.join().map_err(|_| ThreadError::Join)
    }
}
