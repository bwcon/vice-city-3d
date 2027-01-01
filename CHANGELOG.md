# Changelog

## 1.0.3

Repaired:

- 3D does not stop any more while the world loads, if the graphics mod KZIOX Real is installed. Its AI part makes a small hidden window for a moment, and this mod took that window for the game's. I tested the repair in SUSPECT Native 3.3.0.
- With 3D off, the television screens in the game do not fill `s3d.log` any more.

## 1.0.2

New:

- Compatibility added for SUSPECT Native and for Tequila 1.0.0 and later. I tested SUSPECT Native 3.2.2, and Tequila 1.0.0 and 1.0.1-rc2 with the native engine.
- In SUSPECT Native, while 3D is on, the mod turns off its frame generation, Frame Warp, HDR and Reflex. Your saved settings do not change.
- In SUSPECT Native, a full screen window on 3D glasses is twice as wide as the picture. The mod makes that window as large as the picture, so the notes and menus of other mods keep their full size.
- A short 3D logo with sound plays once while the game loads. Escape, Space, Enter or a click skips it. You can turn it off in the menu, or with `logo=0` in `s3d.ini`.

Repaired:

- A white box with a blue icon does not flash in the middle of the screen any more. It showed for a moment when ViceHook hid its window.
- The eyes do not swap any more after the game loads or after a menu.
- At night, lamps do not shine for a moment without their shadows in the right eye. I saw this in SUSPECT Native.
- The rooms behind some windows are not drawn twice in the right eye any more. In SUSPECT Native they were too bright in that eye.
- Picture width Half works again in Tequila 1.0.0 and later. The mod took its native engine for the classic one, so each eye had the full width and the game was slower.
- With Half in Tequila 1.0.0 and later, the menus and notes of ViceHook use all of the picture, and the menus of Tequila are not twice too wide.
- On 3D glasses, the menu of ViceMenu has its full width. It was half as wide, because ViceMenu measured the window of this mod.

## 1.0.1

- The menu and the notes say "Vice City 3D" in each program that runs the game, not the name of that program.

## 1.0.0

The first public version.

- Full 3D, which draws each eye, and Fast 3D, which makes both eyes from one picture.
- Side by side, half side by side, and top and bottom.
- Light, shadows, reflections and DLSS memory for each eye.
- The crosshair and the markers at the distance of what they point at.
- An own depth for iron sights and for cutscenes, and an automatic convergence for comfort.
- A menu in the game for the keyboard and the gamepad.
- The menus of other mods and of ReShade are in each eye.
- Tested in Tequila (native engine), Vodka Continued and Larp More Better.
