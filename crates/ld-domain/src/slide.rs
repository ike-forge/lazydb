//! Queries growing or shrinking as it takes or loses focus. Counted in
//! [`Msg::Frame`](crate::Msg::Frame)s, so the domain still reads no clock.

use crate::config::TransitionMs;

/// How often `ld-app` sends a frame while a slide runs.
pub const FRAME_MS: u16 = 16;

/// Where Queries is heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toward {
    /// Focused: its focused share.
    Expanded,
    /// Unfocused: hugging its buffer.
    Resting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slide {
    toward: Toward,
    frame: u16,
    frames: u16,
}

impl Slide {
    /// `None` when transitions are off. Turning one under way back starts
    /// where it stands rather than from the far end.
    #[must_use]
    pub fn start(length: TransitionMs, toward: Toward, running: Option<Self>) -> Option<Self> {
        let frames = length.get().div_ceil(FRAME_MS);
        if frames == 0 {
            return None;
        }
        let frame = running
            .filter(|slide| slide.toward != toward)
            .map_or(0, |slide| {
                frames.saturating_sub(slide.frame * frames / slide.frames.max(1))
            });
        Some(Self {
            toward,
            frame,
            frames,
        })
    }

    #[must_use]
    pub const fn toward(self) -> Toward {
        self.toward
    }

    /// True once it has arrived.
    pub fn advance(&mut self) -> bool {
        self.frame = self.frame.saturating_add(1);
        self.frame >= self.frames
    }

    /// Ease-out cubic, in thousandths of the way.
    #[must_use]
    pub fn progress(self) -> u16 {
        let done = u64::from(self.frame.min(self.frames)) * 1000 / u64::from(self.frames.max(1));
        let left = 1000 - done;
        u16::try_from(1000 - left * left * left / 1_000_000).unwrap_or(1000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn length(ms: u16) -> TransitionMs {
        TransitionMs::try_new(ms).unwrap()
    }

    #[test]
    fn zero_turns_it_off() {
        assert_eq!(Slide::start(length(0), Toward::Expanded, None), None);
    }

    #[test]
    fn it_eases_out_and_arrives() {
        let mut slide = Slide::start(length(200), Toward::Expanded, None).unwrap();
        assert_eq!(slide.progress(), 0);
        assert!(!slide.advance());
        let first = slide.progress();
        assert!(
            first > 1000 / 13,
            "faster than linear at the start: {first}"
        );
        let mut frames = 1;
        while !slide.advance() {
            frames += 1;
        }
        assert_eq!(frames + 1, 13);
        assert_eq!(slide.progress(), 1000);
    }

    #[test]
    fn turning_back_starts_where_it_stands() {
        let mut slide = Slide::start(length(200), Toward::Expanded, None).unwrap();
        (0..3).for_each(|_| {
            slide.advance();
        });
        let back = Slide::start(length(200), Toward::Resting, Some(slide));
        assert_eq!(back.map(|s| s.frame), Some(10));
        let again = Slide::start(length(200), Toward::Expanded, Some(slide));
        assert_eq!(again.map(|s| s.frame), Some(0));
    }
}
