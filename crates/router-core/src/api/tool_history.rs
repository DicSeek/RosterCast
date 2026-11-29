use std::collections::BTreeMap;

use crate::affinity::AffinityKey;

#[derive(PartialEq, Eq)]
enum Stage {
    Call,
    ResultWithoutCall,
    Paired,
    Answered,
}

/// Tool state is portable only after a replayable call/result pair, an assistant
/// response to the tool batch, and a separate new user turn. Merely appending
/// user text (including text in an Anthropic tool-result message) does not close it.
#[derive(Default)]
pub(super) struct ToolHistory<'a>(BTreeMap<&'a str, Stage>);

impl<'a> ToolHistory<'a> {
    pub(super) fn call(&mut self, id: &'a str) {
        self.0.entry(id).or_insert(Stage::Call);
    }

    pub(super) fn result(&mut self, id: &'a str) {
        let stage = self.0.entry(id).or_insert(Stage::ResultWithoutCall);
        if *stage == Stage::Call {
            *stage = Stage::Paired;
        }
    }

    pub(super) fn assistant(&mut self) {
        if self
            .0
            .values()
            .any(|s| matches!(s, Stage::Call | Stage::ResultWithoutCall))
        {
            return;
        }
        for stage in self.0.values_mut() {
            if *stage == Stage::Paired {
                *stage = Stage::Answered;
            }
        }
    }

    /// Returns whether no tool round remains in progress.
    pub(super) fn new_user(&mut self) -> bool {
        self.0.retain(|_, stage| *stage != Stage::Answered);
        self.0.is_empty()
    }

    pub(super) fn pending(self) -> impl Iterator<Item = AffinityKey> + 'a {
        self.0
            .into_keys()
            .map(|id| AffinityKey::ToolCallId(id.into()))
    }
}
