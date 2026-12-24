# converter

Converts images in bulk, on Windows and Linux. Drop files or folders on the window, pick a format and press Convert. Everything runs on your computer.

<img src="screenshot.png" width="460" alt="Converter window with 120 files loaded">

## Formats

- Opens WEBP, AVIF, JPG, PNG, GIF, BMP, TIFF and ICO.
- Saves JPG, PNG, WEBP, GIF, BMP, TIFF and ICO, or one PDF with a page per image.
- Animated WEBP and PNG files convert to GIF.

## Install

Download the file for your system from [Releases](https://github.com/ethanilott/converter/releases):

- Windows: `Converter-<version>-setup.exe`
- Debian and Ubuntu: `converter_<version>_amd64.deb`
- Fedora and openSUSE: `converter-<version>-1.x86_64.rpm`
- Other Linux: `converter-<version>-linux-x86_64.tar.gz`, which holds only the program

The builds are not signed, so Windows shows a warning the first time. Choose More info, then Run anyway.

## Usage

- Results go into a `converted` folder next to the originals. Originals are never changed, and existing files are never replaced.
- Folders are searched with everything inside them. Files that can't be converted are listed with the reason.
- "Add to right-click menu" adds Convert to JPG and Convert to PNG for images and folders. On Windows 11 they are under "Show more options". On Linux this works in Nautilus, Nemo, Dolphin and Thunar.
- Converted JPG, PNG and WEBP files keep the date, camera details and color profile of a photo, but not its location.

### Quality

| | JPG | WEBP | PDF |
|---|---|---|---|
| Best | 98, full color | lossless | lossless |
| High | 92, full color | 90 | JPG 92 |
| Small | 80 | 75 | JPG 80 |

The other formats have no setting. They are lossless, except that GIF has 256 colors and ICO is at most 256 pixels wide or tall.

Files already in the chosen format are copied unchanged, and JPGs go into a PDF unchanged. Only Small compresses them again, when that saves space.

## Build

Needs Rust 1.98+, a C compiler, CMake and [NASM](https://nasm.us).

```sh
cargo build --release   # app for the current system
cargo test
```

`build/package.sh` builds the installer and packages for both systems into `dist/`. It runs on Linux and also needs mingw-w64, [NSIS](https://nsis.sourceforge.io), Go and the `x86_64-pc-windows-gnu` Rust target.

Pushing a `v*` tag that matches the version in `Cargo.toml` runs it and publishes a release.

## Limits

- Images over 2 GB when decoded are rejected.
- Only the first page of a TIFF is converted, and TIFFs with a color palette or YCbCr colors are not supported.
- Photo details are not read from AVIF files.
- Files that are copied unchanged keep their location.
- On Linux, turn off the right-click menu before removing the app, or its entries stay behind.
