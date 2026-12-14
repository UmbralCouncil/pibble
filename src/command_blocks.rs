//! OSC 133 command-block index (Phase 3).
//!
//! Pure bookkeeping over char offsets in the terminal text projection:
//! the engine emits `SemanticMarker`s with the offset at parse time; the
//! widget feeds them here. Offsets are valid while the referenced lines
//! remain in scrollback — when the scrollback cap evicts old lines the
//! projection shifts and stored offsets go stale. Adjusting for eviction
//! needs line-based anchoring from the engine (Phase 4 work); until then
//! navigation simply clamps into range.

use crate::terminal::SemanticKind;
use std::time::Instant;

#[derive(Clone, Debug)]
pub struct CommandBlock {
    pub prompt_start: usize,
    pub command_start: Option<usize>,
    pub output_start: Option<usize>,
    pub end: Option<usize>,
    pub exit_code: Option<i32>,
    pub started_at: Instant,
}

impl CommandBlock {
    pub fn is_finished(&self) -> bool {
        self.end.is_some()
    }
    pub fn duration(&self) -> Option<std::time::Duration> {
        self.end.map(|_| self.started_at.elapsed())
    }
}

#[derive(Default)]
pub struct CommandBlocks {
    blocks: Vec<CommandBlock>,
}

impl CommandBlocks {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn blocks(&self) -> &[CommandBlock] {
        &self.blocks
    }

    pub fn on_marker(&mut self, kind: SemanticKind, exit_code: Option<i32>, offset: usize) {
        match kind {
            SemanticKind::PromptStart => {
                // A prompt marker while a previous block is unfinished
                // (no D seen): close it implicitly at this offset.
                if let Some(last) = self.blocks.last_mut() {
                    if last.end.is_none() {
                        last.end = Some(offset);
                    }
                }
                self.blocks.push(CommandBlock {
                    prompt_start: offset,
                    command_start: None,
                    output_start: None,
                    end: None,
                    exit_code: None,
                    started_at: Instant::now(),
                });
            }
            SemanticKind::CommandStart => {
                let block = self.current_or_new(offset);
                if block.command_start.is_none() {
                    block.command_start = Some(offset);
                }
            }
            SemanticKind::OutputStart => {
                let block = self.current_or_new(offset);
                if block.output_start.is_none() {
                    block.output_start = Some(offset);
                }
            }
            SemanticKind::CommandFinished => {
                let block = self.current_or_new(offset);
                block.end = Some(offset);
                block.exit_code = exit_code;
            }
        }
    }

    fn current_or_new(&mut self, offset: usize) -> &mut CommandBlock {
        if self.blocks.last().is_none_or(|b| b.end.is_some()) {
            self.blocks.push(CommandBlock {
                prompt_start: offset,
                command_start: None,
                output_start: None,
                end: None,
                exit_code: None,
                started_at: Instant::now(),
            });
        }
        self.blocks.last_mut().unwrap()
    }

    /// Prompt offset of the block at-or-before `offset` (for navigation).
    pub fn prev_prompt_before(&self, offset: usize) -> Option<usize> {
        self.blocks
            .iter()
            .rev()
            .map(|b| b.prompt_start)
            .find(|&p| p < offset)
    }

    pub fn next_prompt_after(&self, offset: usize) -> Option<usize> {
        self.blocks
            .iter()
            .map(|b| b.prompt_start)
            .find(|&p| p > offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_cycle_records_ranges_and_exit() {
        let mut idx = CommandBlocks::new();
        idx.on_marker(SemanticKind::PromptStart, None, 0);
        idx.on_marker(SemanticKind::CommandStart, None, 5);
        idx.on_marker(SemanticKind::OutputStart, None, 12);
        idx.on_marker(SemanticKind::CommandFinished, Some(0), 30);
        assert_eq!(idx.blocks().len(), 1);
        let b = &idx.blocks()[0];
        assert_eq!(
            (b.prompt_start, b.command_start, b.output_start, b.end),
            (0, Some(5), Some(12), Some(30))
        );
        assert_eq!(b.exit_code, Some(0));
        assert!(b.is_finished());
    }

    #[test]
    fn failed_command_records_exit_code() {
        let mut idx = CommandBlocks::new();
        idx.on_marker(SemanticKind::PromptStart, None, 0);
        idx.on_marker(SemanticKind::CommandFinished, Some(127), 40);
        assert_eq!(idx.blocks()[0].exit_code, Some(127));
    }

    #[test]
    fn ctrl_c_without_d_closes_on_next_prompt() {
        let mut idx = CommandBlocks::new();
        idx.on_marker(SemanticKind::PromptStart, None, 0);
        idx.on_marker(SemanticKind::CommandStart, None, 3);
        // No D (user Ctrl+C'd, shell reprinted prompt):
        idx.on_marker(SemanticKind::PromptStart, None, 20);
        assert_eq!(idx.blocks().len(), 2);
        assert_eq!(idx.blocks()[0].end, Some(20));
        assert!(!idx.blocks()[1].is_finished());
    }

    #[test]
    fn navigation_helpers() {
        let mut idx = CommandBlocks::new();
        for off in [0usize, 50, 120] {
            idx.on_marker(SemanticKind::PromptStart, None, off);
        }
        assert_eq!(idx.prev_prompt_before(120), Some(50));
        assert_eq!(idx.prev_prompt_before(0), None);
        assert_eq!(idx.next_prompt_after(50), Some(120));
        assert_eq!(idx.next_prompt_after(999), None);
    }

    #[test]
    fn markers_without_prompt_open_implicit_block() {
        let mut idx = CommandBlocks::new();
        idx.on_marker(SemanticKind::OutputStart, None, 10);
        idx.on_marker(SemanticKind::CommandFinished, Some(2), 25);
        assert_eq!(idx.blocks().len(), 1);
        assert_eq!(idx.blocks()[0].prompt_start, 10);
        assert_eq!(idx.blocks()[0].exit_code, Some(2));
    }
}
