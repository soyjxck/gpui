//! Two-finger pinch recognition over raw pointers.
//!
//! Android derives [`gpui::PlatformInput::Pinch`] from its raw pointers, because GPUI's touch
//! recogniser ignores the second finger. This is the Android counterpart of the iOS
//! `UIPinchGestureRecognizer` path. Raw touches keep flowing to GPUI unchanged, as on iOS.
//!
//! The first two pointers that are down form the pinch; a third is ignored. When one of the two
//! lifts the pinch ends, and the finger left does not start another until a new second finger
//! lands. `delta` is per step, as `gpui::PinchEvent::delta` documents it: this distance over the
//! last emitted one, less 1 (so `0.1` is a 10% zoom in).
//!
//! Plain `std`, so it is unit-tested on the host with `cargo test --lib pinch`.

/// A pinch phase, the same four as `gpui::TouchPhase`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PinchPhase {
    Started,
    Moved,
    Ended,
    Cancelled,
}

/// One step of a pinch, positions in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PinchStep {
    pub phase: PinchPhase,
    /// The midpoint of the two fingers.
    pub x: f32,
    pub y: f32,
    /// This step's distance over the previous emitted one, less 1 (0 on start and end).
    pub delta: f32,
}

/// What a pointer did, as the platform reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointerPhase {
    Down,
    Move,
    Up,
    Cancel,
}

const MIN_DISTANCE: f32 = 1.0e-3;

#[derive(Clone, Copy)]
struct Pointer {
    id: i32,
    x: f32,
    y: f32,
}

#[derive(Default)]
pub(crate) struct PinchTracker {
    // A touch stream usually has one or two contacts. Keep their positions
    // in arrival order so neither moving nor reading the pair needs hashing.
    pointers: Vec<Pointer>,
    // Only two contacts can start a pinch. Later arrivals append to the
    // vector, and lifting either of the first two always ends the pinch.
    last_distance: Option<f32>,
}

impl PinchTracker {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn midpoint_and_distance(&self) -> (f32, f32, f32) {
        let a = self.pointers[0];
        let b = self.pointers[1];
        (
            (a.x + b.x) * 0.5,
            (a.y + b.y) * 0.5,
            ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt(),
        )
    }

    /// Feeds one pointer update; `Some` when it moves the pinch.
    pub(crate) fn update(
        &mut self,
        id: i32,
        phase: PointerPhase,
        x: f32,
        y: f32,
    ) -> Option<PinchStep> {
        let index = self.pointers.iter().position(|p| p.id == id);
        let pointer = Pointer { id, x, y };
        match phase {
            PointerPhase::Down => {
                if let Some(i) = index {
                    self.pointers[i] = pointer;
                } else {
                    self.pointers.push(pointer);
                }
                if self.last_distance.is_some() || self.pointers.len() != 2 {
                    return None;
                }
                let (mx, my, distance) = self.midpoint_and_distance();
                if distance < MIN_DISTANCE {
                    return None;
                }
                self.last_distance = Some(distance);
                Some(PinchStep {
                    phase: PinchPhase::Started,
                    x: mx,
                    y: my,
                    delta: 0.0,
                })
            }
            PointerPhase::Move => {
                let i = index?;
                let old = std::mem::replace(&mut self.pointers[i], pointer);
                let previous = self.last_distance?;
                if i >= 2 || (old.x, old.y) == (x, y) {
                    return None;
                }
                let (mx, my, distance) = self.midpoint_and_distance();
                if distance < MIN_DISTANCE {
                    return None;
                }
                let delta = distance / previous.max(MIN_DISTANCE) - 1.0;
                self.last_distance = Some(distance);
                Some(PinchStep {
                    phase: PinchPhase::Moved,
                    x: mx,
                    y: my,
                    delta,
                })
            }
            PointerPhase::Up | PointerPhase::Cancel => {
                let i = index?;
                let step = if i < 2 && self.last_distance.take().is_some() {
                    // Include the lifting finger's final movement.
                    self.pointers[i] = pointer;
                    let (mx, my, _) = self.midpoint_and_distance();
                    Some(PinchStep {
                        phase: if phase == PointerPhase::Up {
                            PinchPhase::Ended
                        } else {
                            PinchPhase::Cancelled
                        },
                        x: mx,
                        y: my,
                        delta: 0.0,
                    })
                } else {
                    None
                };
                self.pointers.remove(i);
                step
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PointerPhase::*;

    fn two_down() -> PinchTracker {
        let mut t = PinchTracker::new();
        assert_eq!(t.update(0, Down, 100.0, 100.0), None);
        let s = t.update(1, Down, 200.0, 100.0).unwrap();
        assert_eq!(
            s,
            PinchStep {
                phase: PinchPhase::Started,
                x: 150.0,
                y: 100.0,
                delta: 0.0
            }
        );
        t
    }

    #[test]
    fn moves_give_per_step_ratios() {
        let mut t = two_down();
        let s = t.update(1, Move, 300.0, 100.0).unwrap(); // 100 -> 200
        assert_eq!(s.phase, PinchPhase::Moved);
        assert!((s.delta - 1.0).abs() < 1e-6);
        assert_eq!((s.x, s.y), (200.0, 100.0));
        let s = t.update(1, Move, 400.0, 100.0).unwrap(); // 200 -> 300
        assert!(
            (s.delta - 0.5).abs() < 1e-6,
            "per step, not cumulative: {}",
            s.delta
        );
        let s = t.update(0, Move, 200.0, 100.0).unwrap(); // 300 -> 200
        assert!((s.delta + 1.0 / 3.0).abs() < 1e-6);
    }

    #[test]
    fn unchanged_position_emits_nothing() {
        let mut t = two_down();
        assert_eq!(t.update(1, Move, 200.0, 100.0), None);
    }

    #[test]
    fn a_single_finger_never_pinches() {
        let mut t = PinchTracker::new();
        assert_eq!(t.update(0, Down, 10.0, 10.0), None);
        assert_eq!(t.update(0, Move, 50.0, 50.0), None);
        assert_eq!(t.update(0, Up, 50.0, 50.0), None);
    }

    #[test]
    fn lifting_ends_and_the_remaining_finger_does_not_restart() {
        let mut t = two_down();
        let s = t.update(1, Up, 200.0, 100.0).unwrap();
        assert_eq!(s.phase, PinchPhase::Ended);
        assert_eq!(t.update(0, Move, 120.0, 100.0), None);
        assert_eq!(t.update(0, Up, 120.0, 100.0), None);
    }

    #[test]
    fn a_new_second_finger_starts_a_new_pinch() {
        let mut t = two_down();
        t.update(1, Up, 200.0, 100.0).unwrap();
        // Android reuses pointer id 1.
        let s = t.update(1, Down, 100.0, 300.0).unwrap();
        assert_eq!(s.phase, PinchPhase::Started);
        assert_eq!((s.x, s.y), (100.0, 200.0));
    }

    #[test]
    fn cancel_cancels() {
        let mut t = two_down();
        assert_eq!(
            t.update(0, Cancel, 100.0, 100.0).unwrap().phase,
            PinchPhase::Cancelled
        );
        assert_eq!(t.update(1, Cancel, 200.0, 100.0), None);
    }

    #[test]
    fn a_third_finger_is_ignored() {
        let mut t = two_down();
        assert_eq!(t.update(2, Down, 500.0, 500.0), None);
        assert_eq!(t.update(2, Move, 600.0, 600.0), None);
        let s = t.update(1, Move, 300.0, 100.0).unwrap();
        assert!((s.delta - 1.0).abs() < 1e-6);
        assert_eq!(t.update(2, Up, 600.0, 600.0), None);
        assert!(t.update(1, Move, 250.0, 100.0).is_some());
    }

    #[test]
    fn third_finger_staying_after_a_pair_lifts_does_not_pinch() {
        let mut t = two_down();
        t.update(2, Down, 500.0, 500.0);
        assert_eq!(
            t.update(0, Up, 100.0, 100.0).unwrap().phase,
            PinchPhase::Ended
        );
        assert_eq!(t.update(2, Move, 520.0, 500.0), None);
    }

    #[test]
    fn duplicate_down_reuses_the_contact_and_lifting_uses_its_final_position() {
        let mut t = PinchTracker::new();
        assert_eq!(t.update(17, Down, 10., 10.), None);
        assert_eq!(t.update(17, Down, 15., 10.), None);
        let start = t.update(3, Down, 35., 20.).unwrap();
        assert_eq!((start.x, start.y), (25., 15.));
        assert_eq!(t.update(12, Up, 1., 1.), None);
        let end = t.update(17, Cancel, 25., 30.).unwrap();
        assert_eq!(end.phase, PinchPhase::Cancelled);
        assert_eq!((end.x, end.y), (30., 25.));
        assert_eq!(t.update(17, Move, 10., 10.), None);
    }

    #[test]
    fn third_finger_keeps_its_position_for_the_next_pair() {
        let mut t = two_down();
        t.update(27, Down, 10., 10.);
        t.update(27, Move, 12., 12.);
        t.update(0, Up, 0., 0.);
        assert_eq!(t.update(27, Move, 16., 16.), None);
        t.update(1, Up, 0., 0.);
        let step = t.update(0, Down, 80., 80.).unwrap();
        assert_eq!(step.phase, PinchPhase::Started);
        assert_eq!((step.x, step.y), (48., 48.));
    }

    #[test]
    fn coincident_fingers_do_not_divide_by_zero() {
        let mut t = PinchTracker::new();
        t.update(0, Down, 10.0, 10.0);
        assert_eq!(t.update(1, Down, 10.0, 10.0), None);
        assert_eq!(t.update(1, Move, 10.0, 10.0), None);
    }
}
