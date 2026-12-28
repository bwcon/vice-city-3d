//! What goes on in the game: play, a look along the sights of a gun, or a cutscene. Each can have a depth and a convergence of its own.

use std::sync::atomic::{AtomicU8, Ordering};

use crate::log;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Moment {
    Play,
    Sights,
    Cutscene,
}

/// The camera of play, and the one that the picture comes from: pointers of the title's.
const PLAY_CAMERA: usize = 0x099F_ECE8;
const MAIN_CAMERA: usize = 0x098C_14E8;
/// Along the sights the gun and the hands fill much of the picture from about 0.25 m on. Over the shoulder the
/// near things are more than a metre away.
const AT_THE_EYE: f32 = 0.4;
/// Whether a player aims in any way. It only reads, and 0 is the one who plays.
pub const PLAYER_AIMS: usize = 0x0451_5A10;
pub const PLAYER_AIMS_ENTRY: [u8; 16] = [0x48, 0x83, 0xEC, 0x28, 0xE8, 0x17, 0xA9, 0xF9, 0xFB, 0x48, 0x85, 0xC0, 0x74, 0x24, 0x8B, 0x88];

/// The last one that was seen.
static NOW: AtomicU8 = AtomicU8::new(0);

pub fn now() -> Moment {
    [Moment::Play, Moment::Sights, Moment::Cutscene][usize::from(NOW.load(Ordering::Relaxed)) % 3]
}

/// Asks the title. The near things of the picture are `near` away.
///
/// # Safety
/// On the title's render thread with its image at `base`, which is of the version that `twice` knows.
pub unsafe fn look(base: usize, near: Option<f32>) -> Moment {
    static SIGNS: AtomicU8 = AtomicU8::new(0);
    // SAFETY: numbers of the title's, and a function that only reads.
    let signs = unsafe {
        let pointer = |rva: usize| ((base + rva) as *const usize).read_volatile();
        let (play, main) = (pointer(PLAY_CAMERA), pointer(MAIN_CAMERA));
        let player_aims: extern "system" fn(u8) -> u8 = std::mem::transmute(base + PLAYER_AIMS);
        [
            near.is_some_and(|near| near < AT_THE_EYE),
            (PLAYER_AIMS_ENTRY == ((base + PLAYER_AIMS) as *const [u8; 16]).read_unaligned()) && player_aims(0) & 1 != 0,
            play != 0 && main != 0 && main != play,
        ]
    };
    let moment = judged(signs);
    let coded = signs.iter().fold(0, |all, &sign| all << 1 | u8::from(sign));
    if SIGNS.swap(coded, Ordering::Relaxed) != coded {
        log(&format!("moment: {moment:?}; near, aims, other camera: {:?}", signs.map(u8::from)));
    }
    NOW.store(moment as u8, Ordering::Relaxed);
    moment
}

fn judged([near, aims, other_camera]: [bool; 3]) -> Moment {
    if other_camera {
        Moment::Cutscene
    } else if near && aims {
        Moment::Sights
    } else {
        Moment::Play
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aiming_over_the_shoulder_is_play() {
        assert_eq!(judged([false, true, false]), Moment::Play);
        // The phone, or a wall behind the player.
        assert_eq!(judged([true, false, false]), Moment::Play);
        assert_eq!(judged([true, true, false]), Moment::Sights);
        assert_eq!(judged([true, true, true]), Moment::Cutscene);
    }
}
