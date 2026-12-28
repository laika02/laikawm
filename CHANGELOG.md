# Changelog

## Unreleased

- `material` in a rule draws the blurred background of windows and panels with a shader:
  `frosted`, `glass`, or one of your own. Experimental.
- Changing the configuration file, as themes do, no longer causes a hitch. The file is read
  in the background, and screens keep their buffers and color tables.
- `draw-ahead #true` begins the next frame early while the GPU is too slow for the display.
- With several displays, the one with the highest refresh rate is drawn first. It used to
  miss its moment when all had to be drawn at once, as after switching workspaces.
- Recording the screen, as with OBS, no longer holds everything up until the GPU has
  drawn the picture.
- Virtual machines and remote desktops can get the keys that are bound here.
  `shortcuts-inhibit-toggle`, by default Mod+Escape, takes them back.
- `install.sh` builds, installs and removes laikawm on Arch-based distributions.
- Nested compositor with dwindle tiling, workspaces and key bindings.
- Mouse placement with preview, floating windows and dialogs, maximize,
  fullscreen.
- Layer-shell bars, wallpaper and launchers; scratchpad; sticky windows.
- Several outputs, with workspaces that return after replugging. Simulated in
  the nested backend.
- Tab groups: several windows sharing a tile.
- In the manual layout, `move` follows Sway: also out of and into rows and
  columns, and on to the next output.
- KDL configuration, reloaded on save: bindings, modes, window rules, layout,
  colors, keyboard, startup programs.
- Runs on a text console, driving displays and input devices itself. Not yet
  tested on hardware.
- Screen lock, screenshots, X11 programs through xwayland-satellite,
  workspace buttons in bars, input methods, idle notification.
- Rounded corners, shadows, dimming and opacity.
- `layout { mode "manual"; }`: rows and columns as in Sway. A chosen split
  direction now stays with its window, and directional focus returns to the
  neighbour used last.
- `quit confirm=#true` asks first.
- `workspaces { fresh-at-end #true; }`: the next and previous workspace stop
  once at a new one before wrapping around.
- `window-rule { keep-centered #true; }`: a floating window that changes its own
  size keeps its centre where it is.
- `window-rule { floating-border 0; }`: another border width while a window floats.
- `window-rule { swallow #true; }`: programs take the place of the terminal
  they were started from.
- Window contents keep still while a window changes size, rather than being
  stretched.
- `screen-shader`: everything through a shader, by default one that looks like an
  old tube. Also as an action, and with files and values of your own.
- `profiler "toggle"` as an action, and `laikactl profiler toggle`, show and hide
  the profiler's panel.
- `laikactl profile late` says how many frames were late and why, from the clocks
  of the GPU and the display; the log gets a line a minute while there are any.
- Workspaces follow the fingers evenly, however fast these are and whenever the
  touchpad reports; `gestures { workspace-distance 350; }` says how far.
- `gestures { speed-limit 5; }`: how fast swipes move workspaces at most.
- Fingers that bounce back a little as they are lifted no longer undo a swipe.
- `spring` for animations: with it, workspaces go on at the speed of the fingers
  and swing a little.
- Sticky windows stay above the workspaces that slide past, not below them.
- Floating windows that insist on a size of their own, such as fixed proportions,
  no longer jump while the mouse resizes them.
- Displays show the pointer by themselves, so that moving it no longer draws the
  screen again.
- The pointer is no longer cut off and magnified on scaled displays.
- Resizing with keys follows them closely, and two held at once resize
  diagonally.
- `profiler on` shows frame times on screen, in the colors of the theme;
  `laikactl profile` prints them, and `laikactl profile history` or `follow`
  each frame by itself, with what caused it and what happened in between.
- `follow=#true` on a swipe up or down reports its progress to subscribers, as
  `swipe` events, so that a menu can follow the fingers.
- Workspace swipes track the fingers, also when the last switch is not over. Live blur
  behind floating windows, also bars and launchers by `layer-rule`; tiled ones
  share one blurred wallpaper.
- Animations, background blur, night light (also through gammastep), hooks, and
  `laikactl batch` for several layout changes as one.
- JSON-RPC IPC with event subscriptions, and the `laikactl` command.
- Less work for pointer motion, drags, hidden windows, recordings, and wallpaper
  transitions behind blurred windows.
