# Diffy

A fast, portable compare tool for Windows: folders, text, binary files and images.
One small `.exe`, no installer, no runtime to install.

![Folder compare](docs/folder-compare.png)

![Text compare](docs/text-compare.png)

## Download

Get `diffy.exe` from the [latest release](https://github.com/zxgtor/Diffy/releases/latest) and run it.
Put it anywhere you like; it does not need to be installed.

## Features

**Folder compare**
- Lists both folders right away; file contents are read only when you ask.
- Colors: blue for files that exist on one side only, red for the newer side, gray for identical files.
- Compare contents of the selected items (or everything) in the background, with a Stop button.
- Copy files or folders left ↔ right; expand or collapse the whole tree.
- Double-click a file pair to open it in the matching viewer.

**Text compare**
- Side-by-side view with changed words highlighted inside each line.
- Show all lines, only differences, or only identical lines; long identical runs are folded.
- Jump between differences, copy a difference to the other side, then save either file.
- Overview strip on the left: click a mark to jump to that difference.

**Binary compare**
- Hex view, 16 bytes per row, differing bytes in red.
- Works on very large files: only the visible part is read, the scan runs in the background.

**Image compare**
- Both images on top and a merged difference image below; all three zoom and pan together.
- Status bar shows the pixel under the cursor on both sides and how many pixels differ.

**Other**
- Drag folders or files onto either side.
- Light and dark themes.

Files opened from a folder compare pick their viewer automatically: images by extension,
binary if the file contains zero bytes, text otherwise.

## Command line

```powershell
diffy.exe <left-folder> <right-folder>
diffy.exe <left-file> <right-file>
```

With no arguments Diffy opens an empty folder compare.

## Build from source

Needs [Rust](https://rustup.rs/) (edition 2024).

```powershell
cargo build --release
```

For a fully portable exe that does not need the Visual C++ runtime:

```powershell
$env:RUSTFLAGS = "-C target-feature=+crt-static"; cargo build --release
```

The result is `target\release\diffy.exe`. Built with [egui](https://github.com/emilk/egui).

## License

[MIT](LICENSE)
