# monio-picker-demo

One region pick through the AppKit overlay. It writes the chosen region as a PNG and prints one JSON line.
It is an accessory app: no Dock icon, and the only windows are the overlays.

## Owner command (REAL: ScreenCaptureKit, needs screen recording granted)

Run this on the Mac, in a Terminal the owner already trusts. The demo never prompts for permission.
If screen recording is not granted it exits with code 5 and writes nothing.

```sh
/Volumes/Portable2TB/build/monio-s06-swift/debug/monio-picker-demo --real --out /Volumes/Portable2TB/build/monio-s06-out/real-shot.png
```

Expected:
- One dimmed, frozen overlay per display, with a crosshair and a live pixel size label.
- Drag a region, press Return. The overlay closes, the cursor comes back, and the previously frontmost app is active again.
- Stdout: `{"outcome":"shot",...,"width":W,"height":H,...}` and exit code 0. `real-shot.png` has W x H pixels.
- Esc at any time: stdout `{"outcome":"cancelled","reason":"userEscape"}`, exit code 3, no PNG.
- Click without dragging on a window: no window catalog is supplied, so nothing is selected and Return does nothing.

Check the PNG size with `sips -g pixelWidth -g pixelHeight <file>`.

## Synthetic run (used by tests, no permission needed)

```sh
/Volumes/Portable2TB/build/monio-s06-swift/debug/monio-picker-demo --synthetic --auto-select 100,100,300,200 --out /Volumes/Portable2TB/build/monio-s06-out/shot.png
```

Scripts a region of 300x200 points at (100,100) through the picker session (not the mouse), then Return.
The PNG has 300 x scale by 200 x scale pixels (600x400 on a 2x main display). The image shows a colour gradient and a coordinate label grid.

## Flags

- `--real` / `--synthetic`: frames source. With neither, `--real` is used only when screen recording is already granted.
- `--out <path.png>`: required. Put it on the external volume, not on the system disk.
- `--auto-select x,y,w,h`: global points, AppKit bottom-left origin. Test only.
- `--timeout-seconds N`: default 60. A timeout is reported as cancelled with reason `timeout`.

Exit codes: 0 shot, 3 cancelled, 4 failed, 5 permissionMissing, 2 usage error.
