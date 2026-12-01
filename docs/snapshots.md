# Screenshot tests

AF2's screenshot (visual regression) tests live in `app/src/snapshot.rs`, and
their golden pictures in `app/tests/snapshots/<system>/` (`windows` for now).
They catch what the other tests can't: faint labels, a picture drawn twice,
inverted colours, art over the waveform.

The idea (drive the app into scripted states, compare screenshots) comes from
storytold/craft-libs. None of its code is used.

## How they work

No GPU and no window. Each test:

1. sets up a scene on a fresh `State` and runs the whole window headless
   (`App::headless`, `update_ui`) at 1280 x 800 points. Everything read from
   the shared test profile goes back to its default: preferences (so the
   theme's motion and splash screens are off), the level HUD, the zoom,
   visuals and phase wheel settings, the theme's hues. There's no audio
   device, so the status bar never names this machine's. The layout is the
   workspace's built-in one, never a saved one, so saved-layout versions
   don't matter;
2. keeps running frames, all at the same `time` with egui's animations set
   to land at once, until two frames in a row paint the same thing and no
   theme picture is still decoding (`pictures::DECODING`);
3. tessellates what the last frame painted, as for the screen, at 0.75
   pixels to the point, and fills the triangles in on the CPU with a small
   rasterizer of its own: vertex colours, textures (the font atlas and every
   picture the app uploaded), clip rects, premultiplied alpha, all in gamma
   space as egui's renderers blend. The picture is 960 x 600;
4. compares it with the golden PNG.

Repeated runs give the same pictures byte for byte, alone or in the full
test run.

The fonts are egui's own in these tests: the app adds Windows' 1995 face and
the system's Japanese and symbol fonts where it finds them, and those differ
from machine to machine. Paint callbacks (drawn on the GPU directly) are left
out.

Scenes and themes:

| Scene | Themes |
| --- | --- |
| Waveform editor: a sine, then noise, with the spectrogram shown | Zero Point, Mall Pastel '95, Mall Pastel '95 at Dusk, Grey Desktop '95, Studio Lite |
| Multitrack: three tracks of clips (the overlap demo) | Zero Point, Mall Pastel '95, Grey Desktop '95, Studio Lite |
| Settings window, first page | the same four |

## Checks

- **Goldens.** A pixel differs when a channel is off by more than 24 (of
  255). A shot fails when more than 0.4% of its pixels differ. The tolerance
  covers small rounding differences (sines and the like).
- **Text contrast.** Every text drawn is measured against the mean colour it
  was drawn over (the picture just before the text was painted), by the WCAG
  formula. Under 3:1 is flagged. Some texts aren't checked: see-through text
  (under 60% opaque, such as neon halos and disabled controls), and text that
  something opaque is painted over later (a panel under the Settings window).
  The texts already known to fall short are listed in
  `contrast-<scene>.txt` beside the goldens. A text that isn't on the list
  fails the test. A listed text that now reads fine is noted in the output.
- **Nothing over the waveform.** In the Waveform scene, no picture (a
  textured shape) may be painted over the waveform lanes after the waveform
  itself. The theme's art goes behind.

Every problem in a scene is gathered and reported together.

## Running

    cargo test -p audiform2 snapshot

They run with the normal `cargo test` too. They take about 1.5 seconds and
run alongside the other tests, so they aren't marked `#[ignore]`.

On a failed comparison the test prints the paths of three pictures:
the golden, `target/snapshots/<name>-actual.png` (this run) and
`target/snapshots/<name>-diff.png` (differing pixels in red over the golden,
greyed).

Some things on screen differ by system (the Settings window's Windows and
Linux sections, Cmd on a Mac), so each system keeps its own goldens. On a
system with no folder yet, only the waveform check runs.

## Updating the goldens

After a change that's meant to change the look (a theme, a layout, a panel),
check the actual pictures, then rewrite the goldens:

    AF2_SNAPSHOT_UPDATE=1 cargo test -p audiform2 snapshot

(PowerShell: `$env:AF2_SNAPSHOT_UPDATE=1; cargo test -p audiform2 snapshot`,
then `Remove-Item Env:AF2_SNAPSHOT_UPDATE`.) This rewrites the PNGs and the
known-contrast lists for this system. Commit them with the change and look at
them in the diff: that's the review. A new line in a contrast list is a new
hard-to-read text.

Goldens for Linux: run the same command on Linux. It makes
`app/tests/snapshots/linux/`.

To add a scene or a theme, add it to `Scene` or `looks()` in `snapshot.rs`,
then run once with `AF2_SNAPSHOT_UPDATE=1` to make its golden. Keep the
goldens few: each one is a 960 x 600 PNG of about 100 to 350 KB.
