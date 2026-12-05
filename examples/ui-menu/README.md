# UI Menu example

A Canvas UI scene: a 9-sliced panel with a vertical layout (title, a volume
slider with its label, a fullscreen toggle and a Play button) centred in the
window, a clicks label anchored top-left and a hint anchored bottom-right.
Navigation is on, so Up/Down and Jump work as well as the mouse.

```bash
reign-engine examples/ui-menu --simulate 200 \
  --click "Play@20,Volume:90%@60-80,Fullscreen@100" --input "Down@170,Jump@180"
reign-engine examples/ui-menu --screenshot shot.png --size 1920x1080
```

The output's `ui` list has each `Click`, `ValueChanged` and `Toggled`. To
answer them from a script, make the project a code project, add
Scripts → New Component → UI Menu, put it on the Canvas and point its
`clicks_label` at "Clicks".

Opening the folder adds the built-in assets (`assets/Reign/`) and an
`AGENTS.md`; they aren't checked in.
