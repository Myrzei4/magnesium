<img src="icon.png" width="64" alt="">

# Magnesium

A fast photo viewer and organizer for your home archive. Windows 10 and 11, 64-bit.

**[Download the latest version](https://github.com/Myrzei4/magnesium/releases/latest)**

![Main window: folders on the left, photos on the right](docs/window.webp)

Named after the magnesium flash that photographers once used to light their shots.

## What it does

- **Shows** your folders as they are, or the whole archive by month. Photos stay where they are.
- **Finds** photos by plain words: "July 2019", "Canon", "over 5 MB", a folder, a tag or a caption. Optionally by the text in the picture, too.
- **Organizes** with stars, tags, captions and albums, corrects wrong capture dates, and finds identical and similar photos.
- **Edits:** crop, horizon, light and color, red eyes, faded prints, drawing on photos, background removal, splitting scans.
- **Protects:** backups with every file verified, a check for damaged photos, and repair for some broken JPEGs.
- **Imports** new photos from a phone or memory card into folders by date.

The interface is available in English, Russian, Ukrainian, Belarusian and Polish.

![Editing: crop frame and horizon](docs/edit.webp)

## Getting started

1. Download `Magnesium.zip` and unpack it.
2. Open `magnesium.exe`. It works without installation.
3. To get shortcuts and "Open with" in Explorer, click "Install" in the settings. No administrator rights needed.

The program has no paid code-signing certificate, so Windows may say "Windows protected your PC". If you downloaded the file from this page, click "More info", then "Run anyway".

The archive includes a detailed guide in English and Russian.

## Your photos and the internet

- Photos are never sent anywhere, and there is no account.
- Deleting always asks first and moves files to the Recycle Bin. An original is replaced only if you choose that yourself.
- Stars, rotations, tags and captions are kept next to the photos in a `.viewer.ini` file. Move it together with the photos.
- The program goes online only with your permission, for two things: checking github.com for updates and loading maps from openstreetmap.org.

Updates are signed by the author. If the signature does not match, the program will not install them.

## Building from source

You need Windows and [Rust](https://rustup.rs) with the Visual C++ build tools.

```
cargo build --release
```

The program appears in `target/release/magnesium.exe`. Run the tests with `cargo test`.

The libraries it uses and their licenses are listed in [LICENSES.txt](LICENSES.txt).

Made by Myrzei4.
