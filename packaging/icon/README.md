# Tells app icon

`Tells.icon` is the source, made in Apple's Icon Composer (Xcode 26+): a white
one-eyed robot on aqua with a purple wraparound visor, a metal camera-lens
eye and a speaker grille. Layers, back to front:

| Group | Layers |
|---|---|
| Body | `body` (head, antenna stalk), `mouth` (speaker grille), `body-gloss` |
| Visor | `visor` (red band, antenna ball), `ears` (red end caps) |
| Lens | `lens-bezel`, `lens-glass`, `lens-led`, `lens-shine` |

Dark mode swaps the aqua background for a deep teal gradient.
Icon Composer adds the glass, specular light and shadows on top.

Built files (regenerate with `scripts/build-icon-macos.sh` after editing):

- `mac/Assets.car`, `mac/Tells.icns`: copied into Tells.app by `scripts/bundle-macos.sh`.
- `windows/Tells.ico` (16-256 px): embedded in tells.exe by
  `crates/tells/build.rs` (needs the Windows SDK's rc.exe, which comes with
  the Visual Studio C++ build tools).
- `extensions/chrome/icon-48.png`, `icon-128.png`: the Chrome and Mac Safari
  extensions' icons (Extensions page, popup header).
- `renders/`: 1024 px PNGs of each appearance, and light PNGs at 512, 256,
  192, 180, 128, 64, 48, 32, 24 and 16 px for favicons and web pages.

The menu bar / tray robot and the Chrome toolbar robot are one-color
silhouettes drawn in code (`crates/tells/src/icon.rs`,
`extensions/chrome/robot.js`), not this icon.
