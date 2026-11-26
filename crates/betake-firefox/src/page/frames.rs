pub const FRAME_READ_LIMIT: usize = 256;
pub const FRAME_DEPTH_LIMIT: usize = 16;

pub(crate) struct Frames {
    read: Vec<(i64, Option<usize>)>,
}

impl Frames {
    pub(crate) fn from(frame: i64) -> Self {
        Self {
            read: vec![(frame, None)],
        }
    }

    pub(crate) fn enter(&mut self, parent: usize, frame: i64) -> Option<usize> {
        if self.read.len() > FRAME_READ_LIMIT || self.encloses(parent, frame) {
            return None;
        }
        self.read.push((frame, Some(parent)));
        Some(self.read.len() - 1)
    }

    fn encloses(&self, mut at: usize, frame: i64) -> bool {
        while let Some((known, parent)) = self.read.get(at) {
            if *known == frame {
                return true;
            }
            let Some(parent) = parent else {
                return false;
            };
            at = *parent;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{FRAME_READ_LIMIT, Frames};

    #[test]
    fn a_frame_is_not_entered_inside_itself() {
        let mut frames = Frames::from(0);
        let child = frames.enter(0, 1).unwrap();
        assert_eq!(None, frames.enter(child, 0));
        assert_eq!(None, frames.enter(child, 1));
        assert!(frames.enter(child, 2).is_some());
        assert!(frames.enter(0, 2).is_some());
    }

    #[test]
    fn no_more_frames_are_entered_past_the_limit() {
        let mut frames = Frames::from(0);
        let entered = (1..)
            .take(FRAME_READ_LIMIT * 2)
            .filter_map(|frame| frames.enter(0, frame))
            .count();
        assert_eq!(FRAME_READ_LIMIT, entered);
    }
}
