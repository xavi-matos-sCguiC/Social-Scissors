//! Tasks: the concrete steps each swipe decision expands into.

pub mod generate;
pub mod queue;
pub mod types;
pub mod wording;

pub use generate::{task_id, tasks_for};
pub use types::{
    LinkOutAction, Task, TaskError, TaskId, TaskKind, TaskMode, TaskState, WaitReason,
};
pub use wording::task_label;
