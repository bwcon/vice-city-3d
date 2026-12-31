![Vice City 3D: a red sports car drives out of a neon frame on a wet beach road at night](docs/banner.jpg)

# Vice City 3D

[![Latest release](https://img.shields.io/github/v/release/bwcon/vice-city-3d?color=ff3c96)](https://github.com/bwcon/vice-city-3d/releases)
[![Downloads](https://img.shields.io/github/downloads/bwcon/vice-city-3d/total?color=3fdde6)](https://github.com/bwcon/vice-city-3d/releases)
[![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-30363d)](LICENSE)

**Play the story mode of Vice City in side-by-side or top-and-bottom 3D, on AR glasses, a 3D TV or a 3D projector.** You do not need a headset.

**[⬇ Download](https://github.com/bwcon/vice-city-3d/releases)** · [Install](#install) · [Recommended settings](#recommended-settings) · [Keys](#keys) · [Problems](#problems) · [Thank you](#thank-you)

🌴 **[See the mod in 3D on its page](https://bwcon.github.io/vice-city-3d/)** · **[Check out my other mods here](https://bwcon.github.io/vcmods/)**

> [!IMPORTANT]
> **3D does not work with frame generation, Frame Warp or HDR.** While 3D is on, the mod turns off DLSS frame generation. The native engine of Tequila and SUSPECT Native also start without the other three: Frame Warp, HDR, and FSR or XeSS frame generation. In all other programs, turn these three off yourself. The mod does not change your saved settings.

## What it does

- **Full 3D** draws each moment of the game twice, once for each eye. The depth is real.
- **Fast 3D** makes both eyes from one picture and its depth. It costs about what 2D does, but near things have soft edges.
- **The crosshair and the markers** lie at the distance of the thing that they point at. The map lies in the screen.
- **Each eye has its own light, shadows, reflections and DLSS memory**, so they match and stay calm.
- **Iron sights and cutscenes** have their own depth.
- **A menu in the game** (Ctrl+F9) changes all of this, with the keyboard or a gamepad.

![The menu of the mod, with depth, convergence, layout and comfort settings](docs/menu.jpg)

## See the 3D now, without glasses

This picture is in **cross-eyed 3D**. Cross your eyes until the two dots become three. Then look at the picture in the middle. [More pictures and other ways to see them](https://bwcon.github.io/vice-city-3d/#see) are on the page of the mod.

![Cross-eyed 3D: palm trees, a pink sports car and a woman in white](docs/cross-eyed.jpg)

## What you need

- Game build **1.0.2.1**. With another build, 3D stays off and a message tells you why.
- One of these programs to run the game:

  | Program | Tested version | Notes |
  |---|---|---|
  | Tequila, native engine | 1.0.0 | Recommended: the best picture and the best speed |
  | Vodka Continued, normal renderer | 1.1.3 | Its native renderer does not load mods |
  | Larp More Better | 0.8.1 | |
  | SUSPECT Native | 3.2.2 | New in 1.0.2. Set its frame rate cap to 120. The mod also turns off Reflex while 3D is on. |

- An NVIDIA RTX card with DLSS on. The mod is not tested on other cards.
- A screen that accepts side-by-side or top-and-bottom 3D.

## Install

1. Close the game.
2. Download the zip from [Releases](https://github.com/bwcon/vice-city-3d/releases) and open it.
3. Copy `vice_city_3d.dll` into the `mods` folder of the program that runs your game.
4. Set the [recommended settings](#recommended-settings).
5. Set your glasses or TV to side-by-side 3D.
6. Start the game. Press **Ctrl+F9** for the menu.

To remove the mod, delete `vice_city_3d.dll`, `s3d.ini`, `s3d.log` and the folder `shots`.

## Recommended settings

Set these in the program that runs your game. The names can differ a little between programs.

**Must be like this**

| Setting | Value | Why |
|---|---|---|
| Frame generation | **Off** | It mixes the pictures of the two eyes |
| Frame Warp | **Off** | It moves one eye and not the other |
| HDR | **Off** | The markers and the crosshair get their depth only without HDR |

**Best picture and speed**

| Setting | Value | Why |
|---|---|---|
| Upscaler | DLSS | Each eye gets its own DLSS memory |
| Ray Reconstruction | On | It gives the calmest shadows and reflections |
| Raw reflections | On | They go to Ray Reconstruction without another filter |
| DLSS mode | Performance | Full 3D draws everything twice. Use Quality if your card has time left |
| Resolution | 1920x1080 | Glasses in 3D mode show 1920x1080 for each eye |
| Frame rate limit | 120, or no limit | The program counts each eye, so a limit of 60 gives you 30. The default of SUSPECT Native is 30, which gives you only 15 |
| Motion blur, depth of field, vignette | Off | They look wrong or tiring in 3D |

**If you want more speed, change these first**

1. Volumetrics: Medium.
2. Reflections, mirrors and ray tracing detail (BVH): Medium.
3. Crowd and traffic density: 85% or less.
4. In Tequila native, set **Picture width** to Half in the menu of the mod, and start the game again.
5. Change to Fast 3D with Ctrl+Shift+F9.

**In the menu of the mod (Ctrl+F9)**

| Setting | Start with | For strong pop-out |
|---|---|---|
| Depth | 3 % | 4 % |
| Convergence | 4 m | 4 m |
| Pop-out limit | 12 % | 20 % |
| Light and shadow | Each eye | Each eye |

The frame counter of the program also counts each eye. If it shows 60, you see 30 full 3D pictures in a second.

On cards with 12 GB or less, the mod can use about 1.2 GB more video memory than 2D, because both eyes need the same sky and light in a frame. If the game stutters, use smaller textures.

## Layouts

| Layout | When you get it |
|---|---|
| Full side by side (SBS) | By itself, on a screen that is twice as wide as others, for example 3840x1080 |
| Half side by side (HSBS) | By itself, on any other screen, for example 1920x1080 or 3840x2160 |
| Top and bottom (TAB) | Choose it in the menu (Ctrl+F9), in the line Layout |

Your glasses or TV must be in the same mode. The layout does not change the speed, because the game draws whole pictures and the mod fits them to the screen after that.

For more speed, open the menu and set Picture width to Half. Then start the game again. The game draws each eye at half the width, and the mod stretches it. The picture is a little softer. This works with all layouts, but only in the native engine of Tequila.

## Keys

| Keys | What they do |
|---|---|
| Ctrl+F9 | Opens and closes the menu. The arrow keys choose and change. On a gamepad, use the D-pad or the left stick, and B to close. The game does not get the gamepad while the menu is open |
| Ctrl+F8 | Turns 3D off and on. The next start of the game does the same |
| Ctrl+Shift+F9 | Changes between Full 3D and Fast 3D. Each keeps its own depth |
| Ctrl+F3, Ctrl+F4 | Less depth, more depth |
| Ctrl+F5, Ctrl+F6 | Less pop-out, more pop-out |
| Ctrl+F7 | Swaps the eyes |
| Ctrl+Shift+F7 | Turns the automatic convergence off and on |
| Ctrl+Shift+F8 | Turns the depth of the markers and the crosshair off and on |
| Ctrl+F2 | Light and shadow: each eye, or shared, which is faster but flickers |
| Ctrl+F11 | Saves a picture into the folder `shots` |

## The logo at the start

While the game loads, a short 3D logo with sound plays once. If the game shows its opening film, the logo comes after the film. Escape, Space, Enter or a click skips the logo. To turn it off, open the menu and set "3D logo at the start" to off. You can also write `logo=0` in `s3d.ini`.

## Comfort

The automatic convergence acts only while something large comes too far out of the screen, for example the phone. If near things look double, make the pop-out limit in the menu smaller. If it acts too often, make the limit larger.

Iron sights and cutscenes have their own depth and convergence. To change them, use the keys for depth and convergence while you look along the sights or while the cutscene runs. Normal aiming changes nothing.

## Problems

- **The picture is slow:** see [If you want more speed](#recommended-settings). Full 3D draws everything twice.
- **You see double or torn pictures:** if you started the game with 3D off, start it again with 3D on. The mod then turns off DLSS frame generation. Turn off Frame Warp and all other frame generation yourself.
- **You use ViceHook:** its notifications, and the menus of its mods, draw on top of the 3D picture. They are in both eyes, flat at the depth of the screen. I tested this in Tequila.
- **You use ReShade:** its menu and its effects are in each eye. Effects that use the depth of the picture can be wrong in 3D. If the picture is wrong, turn those effects off first.
- **The shadows flicker:** make sure that Ray Reconstruction is on. In Tequila native, the line `raw_shadows=1` in `s3d.ini` must be there too.
- **The markers and the crosshair have no depth:** turn off HDR.
- **Near things look far away:** press Ctrl+F7 to swap the eyes.
- **The arrow keys or the menu do nothing:** click into the game first.
- **3D stays off:** read the last lines of `s3d.log` in the `mods` folder.

## Build it yourself

You need Rust on Windows. `cargo test` runs without the game. `S3D_GAME=<path of the game's exe>` also compares the places in the code with your own copy of the game, and `S3D_WINDOW_TEST=1` shows a test window for some seconds. `release.ps1` makes the zip.

## Thank you

This mod exists because other people shared their work. Thank you to all of them, and to everybody who helped on these projects.

**Their code or work is in the mod**

- **VI-vr-port** by **dariulone**. It found the places in the game and the order for drawing the second eye. This mod stands on that work.
- **Vodka** by **skuza**. The look of the menu comes from it.
- **[Archivo](https://github.com/Omnibus-Type/Archivo)** by **Omnibus-Type**, the font of the menu.

**The old school 3D veterans**

- **[3DMigoto](https://github.com/bo3b/3Dmigoto)** by **Chiri**, **bo3b** and **DarkStarSword**, with **Flugan**, **helifax**, **mike_ar69**, **llyzs**, **ColAngel**, **DHR**, **Schwing** and **davegl1234**. The crosshair at the distance of its target and the automatic convergence follow their ideas.
- The **[3d-fixes](https://github.com/DarkStarSword/3d-fixes)** by **DarkStarSword**, and everybody at **[Helix Mod](https://helixmod.blogspot.com)** who repaired games for 3D, one shader at a time.
- **[MasterOtaku](https://github.com/masterotaku)**, who helps to keep the 3D scene alive, with game fixes, a [guide to stereoscopic 3D](https://github.com/masterotaku/stereoscopic-3d-guide) and a [backup of the 3D Vision fixes](https://github.com/masterotaku/fixes-backup).
- **[VRto3D](https://github.com/oneup03/VRto3D)** by **oneup03**, which brings VR games to 3D TVs, projectors and glasses.
- **[UU3D](https://github.com/oneup03/UU3D)**, also by **oneup03**. Depth as a part of the screen's width, and a limit for the pop-out.

**They run the game and load the mod**

- **Tequila** by **recompdev** and **Xmarc**. Its native engine stands on **Hustler** by CoinTosser and **Darner** by TrustNo1.
- **Vodka Continued**, which keeps Vodka alive.
- **Larp More Better**.
- **SUSPECT Native**, which also stands on **Hustler** and **Darner**.

**More help on the way**

- **larp-vr** by **egaliTechnology**. My first test versions of the 3D ran on it.
- **[ViceHook](https://github.com/0x000NULL/vicehook)** by **Ethan Aldrich**, which loads many other mods. They show in both eyes.
- **[ReShade](https://reshade.me)** by **crosire**. It shows in both eyes too.

All licenses are in [THIRD_PARTY.md](THIRD_PARTY.md).

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). The mod contains no game files. This is a fan project, and the makers of the game have nothing to do with it.
