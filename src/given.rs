//! The camera that DLSS is told for each eye is put right: the renderer finds it by the jitter, which both
//! eyes share, so the right eye can get the left one's.

use std::sync::atomic::{AtomicU32, Ordering};

use crate::log;

pub type Matrix = [[f32; 4]; 4];

/// For the log, of each eye: cameras that were right, that were put right, and that are no such view.
static CAMERAS: [[AtomicU32; 3]; 2] = [const { [const { AtomicU32::new(0) }; 3] }; 2];

/// Whether `told` is another view of the world than `true_one`, but written in the same way. `None`: it
/// is not one of the world at all.
fn differs(told: &Matrix, true_one: &Matrix) -> Option<bool> {
    let most = |rows: std::ops::Range<usize>| rows.flat_map(|r| (0..3).map(move |c| (r, c))).map(|(r, c)| (told[r][c] - true_one[r][c]).abs()).fold(0.0, f32::max);
    let (turned, moved) = (most(0..3), most(3..4));
    (turned < 0.5 && moved < 5.0).then_some(turned > 1e-4 || moved > 0.004)
}

/// Puts `told`, the view that DLSS is told for eye `pass`, right.
pub fn camera(told: &mut Matrix, true_one: &Matrix, pass: usize) {
    let kind = match differs(told, true_one) {
        Some(false) => 0,
        Some(true) => 1,
        None => 2,
    };
    if CAMERAS[pass][kind].fetch_add(1, Ordering::Relaxed) == 0 && kind > 0 {
        log(&format!("DLSS: eye {pass} was told the camera {told:.3?}, and it is {true_one:.3?}"));
    }
    if kind == 1 {
        *told = *true_one;
    }
}

/// For the log.
pub fn cameras() -> [[u32; 3]; 2] {
    CAMERAS.each_ref().map(|eye| eye.each_ref().map(|n| n.swap(0, Ordering::Relaxed)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_right_eye_is_told_its_own_camera() {
        let right = [[0.0, 0.0, 1.0, 0.0], [1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [1500.25, -30.5, 820.0, 1.0]];
        let mut told = right;
        told[3][0] += 0.12;
        assert_eq!(differs(&told, &right), Some(true));
        camera(&mut told, &right, 1);
        assert_eq!(told, right);
        assert_eq!(differs(&told, &right), Some(false));
        // One relative to the camera stays as it is.
        let mut relative = right;
        relative[3] = [0.0, 0.0, 0.0, 1.0];
        let was = relative;
        camera(&mut relative, &right, 1);
        assert_eq!(relative, was);
        assert_eq!(cameras()[1], [0, 1, 1]);
    }
}
