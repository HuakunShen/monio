# monio-render

Edit and export a monio recording (`.rec` folder) without a GUI, from a shell or from an AI agent. It needs no macOS
permission, uses no network and never writes inside a `.rec` folder.

```bash
swift build -c release --package-path swift --product monio-render
```

## Command line

```
monio-render inspect  <rec>
monio-render init     <rec> [--project edit.json] [--overwrite]
monio-render validate <rec> [--project edit.json]
monio-render autozoom <rec> [--project edit.json] [--scale 1.9]
monio-render frame    <rec> --at SECONDS --out x.png [--project edit.json] [--max-dimension N]
monio-render export   <rec> --out x.mp4 [--project edit.json] [--overwrite]
monio-render mcp      --root ABS_DIR
```

Every command prints one JSON object. Success is `{"ok":true,...}` with exit 0. Failure is
`{"ok":false,"error":{"code":...,"message":...,"problems":[...]}}` with exit 1 (2 for a usage error). Branch on `code`,
not on `message`.

The default project is `<recording name>.edit.json` beside the recording. To change anything, edit that file. `frame`,
`export`, `validate` and `autozoom` use an empty project when there is no file yet.

`autozoom` replaces the regions whose `source` is `"auto"` and keeps the others. New regions have `follow: true`, and for a
recording with a separate cursor the `cursor` op gets `clickEffect: true` and, if it was 0, `smoothing: 0.5`. With no usable click it writes nothing
and reports `"written":false`.

Error codes: `usage`, `badArgument`, `notFound`, `pathOutsideRoot`, `wrongFileType`, `insideRecording`,
`destinationExists`, `tooLarge`, `notARecording`, `sourceIncomplete`, `sourceMissing`, `sourceUnreadable`,
`notAProject`, `unsupportedVersion`, `badRecordingPath`, `invalidProject`, `backgroundImageUnreadable`,
`backgroundImageTooLarge`, `emptyOutput`, `cancelled`, `exportFailed`, `writeFailed`, `internalError`.

## edit.json (`monio.edit` version 1)

A working example for a recording folder `take.rec` of at least 10 s with id `take`, saved as `take.edit.json` beside it
(take `recordingId` and the audio track ids from `inspect`, and remove the `audio` op if there is no `mic` track):

```json
{
  "schema": "monio.edit",
  "version": 1,
  "recordingId": "take",
  "recordingPath": "take.rec",
  "ops": [
    { "kind": "trim", "in": 0.5, "out": 9.5 },
    { "kind": "cut", "start": 3.0, "end": 3.8 },
    { "kind": "speed", "start": 6.0, "end": 8.0, "factor": 2 },
    { "kind": "crop", "x": 0.0, "y": 0.05, "w": 1.0, "h": 0.95 },
    { "kind": "cursor", "visible": true, "style": "auto", "scale": 2.0, "clickEffect": true, "smoothing": 0.5 },
    { "kind": "zoomRegion", "id": "intro", "start": 1.0, "end": 2.8, "scale": 1.8, "cx": 0.3, "cy": 0.4, "source": "manual", "follow": true },
    { "kind": "annotation", "shape": "rect", "start": 4.0, "end": 5.5, "x": 0.1, "y": 0.1, "w": 0.3, "h": 0.2,
      "color": { "r": 1, "g": 0.8, "b": 0, "a": 1 }, "lineWidth": 0.006, "filled": false },
    { "kind": "annotation", "shape": "arrow", "start": 4.0, "end": 5.5, "x": 0.6, "y": 0.6, "x2": 0.45, "y2": 0.35 },
    { "kind": "annotation", "shape": "text", "start": 4.0, "end": 5.5, "x": 0.1, "y": 0.34, "h": 0.05, "text": "Click here",
      "color": { "r": 1, "g": 1, "b": 1, "a": 1 } },
    { "kind": "audio", "track": "mic", "gain": 1.2, "muted": false }
  ],
  "render": {
    "width": 1920,
    "height": 1080,
    "fps": 30,
    "background": { "r": 0.09, "g": 0.1, "b": 0.16, "a": 1 },
    "padding": 80,
    "cornerRadius": 16,
    "shadow": { "radius": 40, "offsetY": 18, "opacity": 0.45 }
  }
}
```

All times are **source seconds** (the recording's own timeline), except `frame --at`, which is output time. Positions
and sizes are 0...1 with the origin at the top-left.

| op | fields | notes |
| --- | --- | --- |
| `trim` | `in`, `out` | keep only this range; several trims intersect |
| `cut` | `start`, `end` | remove a range |
| `speed` | `start`, `end`, `factor` (0.25...8) | the later op wins where ranges overlap |
| `crop` | `x`, `y`, `w`, `h` | the last one wins |
| `cursor` | `visible` (true), `style` (`auto`, `arrow`, `hand`, `dot`), `scale` (1.5; 0.25...8), `clickEffect` (false), `smoothing` (0; 0...1) | the last one wins; applies only to recordings made with a separate cursor |
| `zoomRegion` | `start`, `end`, `scale` (1...16), `cx`, `cy` (focus), `source` (`manual`, `auto`), `id`, `follow` (false) | the camera moves in at `start` and out after `end` |
| `zoomPan` | `keyframes`: `[{time, scale, cx, cy, easing}]` | ignored when any `zoomRegion` exists |
| `annotation` | `shape` (`rect`, `arrow`, `text`), `start`, `end`, `x`, `y`; rect `w`, `h`; arrow `x2`, `y2`; text `text`, `h` (line height); `color` (`{r, g, b, a}`, all four), `lineWidth` (fraction of height), `filled` | relative to the visible (cropped, zoomed) frame |
| `audio` | `track` (manifest track id), `gain` (0...4), `muted` | |

- `clickEffect`: a short ring (0.45 s of output) grows from each recorded click, under the cursor. Its size follows the
  drawn cursor, not the zoom. It is drawn even when `visible` is false.
- `smoothing`: eases jitter and sharp turns out of the pointer path without lagging behind it. The pointer is still at
  the recorded position at every click and button release.
- `follow`: the zoomed camera pans with the pointer, keeps still while it moves near the centre, and stays inside the
  frame; `cx`, `cy` are where it starts. It needs a pointer track (without one the region stays on `cx`, `cy`).

All three are off when absent.

| render field | meaning |
| --- | --- |
| `width`, `height` | output pixels, 16...7680, both or neither; without them the output is the cropped source plus padding |
| `fps` | 1...120; used when the cursor is drawn or a zoom is active, otherwise the source rate is kept |
| `background` | `{r, g, b, a}` each 0...1; all four are required |
| `padding`, `cornerRadius` | output pixels, 0...2048 |
| `shadow` | `radius` (0...500), `offsetY`, `opacity` (0...1); all three are required when `shadow` is given |

| `gradient` | optional `{colors: [{r, g, b, a}, ...], angle}`: 2...16 evenly spaced colours across the whole canvas; `angle` in degrees, 0 left to right, 90 (default) top to bottom |
| `backgroundImage` | optional image file, a path relative to the folder of `edit.json`, drawn aspect-fill (centred, edges cropped) |

The backdrop is the image if there is one, else the gradient, else the colour; transparent parts show the colour. It is
visible only around the content, so it needs `padding` (or an output size with another aspect ratio, or `cornerRadius`).

```json
"render": {
  "padding": 80,
  "gradient": { "angle": 45, "colors": [ { "r": 0.35, "g": 0.2, "b": 0.8, "a": 1 }, { "r": 0.95, "g": 0.45, "b": 0.5, "a": 1 } ] },
  "backgroundImage": "wallpapers/desk.jpg"
}
```

`backgroundImage` may not be absolute or contain `..` (`invalidProject`, problem `badBackgroundImage`; a bad gradient is
`badGradient`). Under `mcp --root` it must also resolve, symlinks followed, inside the root (`pathOutsideRoot`). A file
that is missing or not an image gives `backgroundImageUnreadable`; over 32 MiB or 8192 pixels on a side gives
`backgroundImageTooLarge`. Both are reported by `frame` and `export`, when the image is read.

`validate` and `set_project` report a field that this version does not read as the warning `ignoredField`, and an op of
an unknown kind as `unknownOp`. A known op with a missing or wrongly typed field is the error `malformedOp`.

## MCP server

`monio-render mcp --root ABS_DIR` speaks MCP over stdio (newline-delimited JSON-RPC 2.0).

```json
{
  "mcpServers": {
    "monio-render": {
      "command": "/ABSOLUTE/PATH/monio-render",
      "args": ["mcp", "--root", "/ABSOLUTE/PATH/recordings"]
    }
  }
}
```

Tools: `inspect`, `init`, `get_project`, `set_project`, `validate`, `autozoom`, `preview_frame` (returns an image),
`frame` (writes a PNG), `export`.

What the server enforces:

- every path is resolved (symlinks and `..`) and must be inside `--root`; so must `recordingPath` and each file the
  recording's manifest names;
- `recordingPath` is relative, without `..`;
- nothing is written inside a `.rec` folder; an existing file is replaced only if it is already of the expected type
  (edit project, PNG, MP4/MOV), and a video only with `overwrite: true`;
- unknown arguments are refused; no shell is run and no connection is opened.

The checks assume that nothing else is swapping files or links under the root while a call runs. Requests are handled
one at a time, so give `export` a generous client timeout.

## An agent workflow

1. Record with the `monio` MCP server (`monio mcp`, see `native/README.md`):
   `monio_record_start {"target": "<id from monio_list_targets>", "cursor": "separate"}`, do the demo, then
   `monio_record_stop {"recordingId": "<id>"}`. The take is `<recordings dir>/<id>.rec`; use that directory (or a copy of
   the take in a working folder) as `--root`.
2. `inspect {"recording": "<id>.rec"}` to see the duration and where the clicks were.
3. `autozoom {"recording": "<id>.rec", "scale": 1.8}`.
4. `get_project`, add a `cursor` op and set `render` (size, background, padding, corners, shadow), then `set_project`.
5. `preview_frame {"recording": "<id>.rec", "at": 2.0}`, look at it, adjust, repeat.
6. `export {"recording": "<id>.rec", "out": "demo.mp4"}`.
