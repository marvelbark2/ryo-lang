//! The lexer's mode state: what it reads next, and what each open string,
//! tag, element and hole returns to.
//!
//! See the design note of [`crate::lex`], "The mode state".

use std::collections::BTreeMap;

/// What a tag's `>` opens (§2.10): decided by the tag's name alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Content {
    /// Nothing: a void element, or the end of an end tag.
    None,
    /// Markup text; after the end tag of a void element, that of the element
    /// or fragment around it.
    Text,
    /// Raw text: `script` and `style`.
    Raw,
}

/// What the lexer reads next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Mode {
    /// Code outside every hole.
    Code,
    /// Code inside a hole, which the `}` that matches its `{` leaves.
    Hole,
    /// Between the quotes of a string, `sql` or `sh` literal with holes.
    Template,
    /// The name of a tag, or the part of a dotted name after a `.`.
    TagName { end: bool, dotted: bool },
    /// The `.` right after a part of a dotted name.
    TagDot { end: bool },
    /// A tag after its name: attributes and the tag's end.
    Attributes(Content),
    /// The content of an element or a fragment.
    Text,
    /// The content of a `script` or `style` element.
    RawText,
}

/// The number of a frame in [`Frames`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct FrameId(u32);

impl FrameId {
    /// Nothing is open.
    const TOP: FrameId = FrameId(u32::MAX);
}

/// The whole state of the lexer but its text and its frames; it is `Copy`,
/// so a checkpoint is a copy of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct State {
    /// Where the next token's gap begins.
    pub pos: u32,
    /// The innermost open string, element, fragment or hole.
    pub frame: FrameId,
    /// In [`Mode::Hole`], the `{` and `.{` opened in the hole and not closed.
    pub braces: u32,
    /// What is read next.
    pub mode: Mode,
}

impl State {
    /// The state at the start of a text.
    pub const START: State = State {
        pos: 0,
        frame: FrameId::TOP,
        braces: 0,
        mode: Mode::Code,
    };
}

/// An open string with holes, element, fragment or hole: where it opened and
/// the state to return to when it closes. A frame never changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Frame {
    /// The offset of the token that opened it.
    pub at: u32,
    parent: FrameId,
    braces: u32,
    /// The mode it opened in.
    pub outer: Mode,
}

/// Every frame made so far, each kept once.
///
/// **Invariant.** No two frames held are equal. A frame is a function of
/// the state it was opened in and the offset of its opener, so reading a
/// token again from the same state, in the same context, finds the frame it
/// made the first time and adds nothing.
///
/// `path` holds the frames whose opener lay past every opener before it, in
/// increasing order of `at`: all of them, for a text read without going
/// back. A frame opened after going back is looked up there by its offset;
/// only one that differs (the text before it was read in other contexts)
/// goes to `others`.
#[derive(Clone, Debug, Default)]
pub(super) struct Frames {
    path: Vec<Frame>,
    others: Vec<Frame>,
    other_ids: BTreeMap<Frame, FrameId>,
}

impl Frames {
    /// Enters `mode` at the token at `at`, from `state`.
    #[inline]
    pub fn enter(&mut self, state: &mut State, at: u32, mode: Mode) {
        let frame = Frame {
            at,
            parent: state.frame,
            braces: state.braces,
            outer: state.mode,
        };
        state.frame = match self.path.last() {
            Some(last) if last.at >= at => self.again(frame),
            _ => {
                self.path.push(frame);
                FrameId(self.path.len() as u32 - 1)
            }
        };
        state.braces = 0;
        state.mode = mode;
    }

    /// The number of a frame opened no further than one before it.
    #[cold]
    fn again(&mut self, frame: Frame) -> FrameId {
        let found = self.path.binary_search_by_key(&frame.at, |f| f.at);
        if let Ok(i) = found
            && self.path[i] == frame
        {
            return FrameId(i as u32);
        }
        if let Some(&id) = self.other_ids.get(&frame) {
            return id;
        }
        // Numbered down from the top, so that both sequences can grow.
        let id = FrameId(FrameId::TOP.0 - 1 - self.others.len() as u32);
        self.others.push(frame);
        self.other_ids.insert(frame, id);
        id
    }

    /// The frame numbered `id`, if one is open.
    #[inline]
    pub fn get(&self, id: FrameId) -> Option<Frame> {
        match self.path.get(id.0 as usize) {
            Some(frame) => Some(*frame),
            None => {
                let i = (FrameId::TOP.0 - id.0).checked_sub(1)?;
                self.others.get(i as usize).copied()
            }
        }
    }

    /// Leaves the innermost frame of `state`, if one is open.
    #[inline]
    pub fn leave(&self, state: &mut State) {
        if let Some(frame) = self.get(state.frame) {
            state.frame = frame.parent;
            state.braces = frame.braces;
            state.mode = frame.outer;
        }
    }

    /// The number of frames held.
    #[cfg(test)]
    fn len(&self) -> usize {
        self.path.len() + self.others.len()
    }

    /// The bytes of the frames held, at allocated capacity; the index of
    /// `others` is counted by its entries.
    pub fn heap_bytes(&self) -> usize {
        (self.path.capacity() + self.others.capacity()) * size_of::<Frame>()
            + self.other_ids.len() * size_of::<(Frame, FrameId)>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_and_a_state_are_sixteen_bytes() {
        assert!(size_of::<Frame>() <= 16, "{}", size_of::<Frame>());
        assert!(size_of::<State>() <= 16, "{}", size_of::<State>());
    }

    #[test]
    fn a_frame_opened_again_is_found() {
        let mut frames = Frames::default();
        let mut s = State::START;
        for at in 0..100 {
            frames.enter(&mut s, at, Mode::Hole);
        }
        assert_eq!(frames.len(), 100);
        // The same path again: nothing new.
        let mut s = State::START;
        let mut ids = Vec::new();
        for at in 0..100 {
            frames.enter(&mut s, at, Mode::Hole);
            ids.push(s.frame);
        }
        assert_eq!(frames.len(), 100);
        // Another path: from the first change on, its own frames, once.
        for _ in 0..3 {
            let mut t = State::START;
            for at in (0..100).filter(|at| *at != 50) {
                frames.enter(&mut t, at, Mode::Hole);
            }
            assert_eq!(frames.len(), 149);
            for _ in 0..99 {
                assert_ne!(t.frame, FrameId::TOP);
                frames.leave(&mut t);
            }
            assert_eq!(t, State::START);
        }
        // The first path is untouched by the second.
        for id in ids.iter().rev() {
            assert_eq!(s.frame, *id);
            frames.leave(&mut s);
        }
        assert_eq!(s, State::START);
        frames.leave(&mut s);
        assert_eq!(s, State::START, "leaving with nothing open does nothing");
    }
}
