//! Independent local computer-use execution engine for SkyDesk.
//!
//! Architectural separation:
//! - Gemini Live supplies intelligence, conversation, visual reasoning, and supervision.
//! - `execution::ExecutionOrchestrator` supplies autonomous local DAG task execution,
//!   parallel safe workers, persistence, cancellation, recovery, and evidence verification.
//! - `desktop_state` supplies authoritative live OS state & external-change detection.
//! - Existing Win32 / UIA / CDP / filesystem / app-registry modules do all real work.

#![allow(dead_code)]

pub mod delegation_protocol;
pub mod orchestrator;
pub mod planner;
pub mod recovery;
pub mod resource_manager;
pub mod scheduler;
pub mod task;
pub mod task_events;
pub mod task_state;
pub mod verification;
pub mod worker;

pub use delegation_protocol::{execute_delegation_tool, is_delegation_tool};
pub use orchestrator::{global, ExecutionOrchestrator};
pub use task::ExecutionState;
pub use task_events::TaskEventKind;
