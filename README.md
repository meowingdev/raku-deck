# Raku Deck

A mixer and stream deck for your PC, controlled from an Android tablet or any browser.

- **Mixer** with volume, mute and live levels for your output, your microphone and every app that plays sound
- **Buttons** for key combos, media keys, programs, websites, sounds, OBS, text snippets and screenshots
- **Bleep** (hold a button and your voice is replaced by a beep, even what you said just before pressing)
- **OBS** scenes, stream, recording, virtual camera, source mute and **clips** of the last 15 s to 3 min
- **System monitor** for CPU, GPU, memory, network, drives and the busiest programs
- **Soundboard** that plays into your microphone, so others hear it too
- Works over your home network. The tablet app is included and is offered for download by the PC.

The interface is available in English, German, Turkish, French, Spanish, Polish and Russian.

## Platforms

| | Windows | Linux |
|---|---|---|
| Branch | `main` | `linux` |
| Tested on | Windows 11 | Arch Linux, Hyprland (Wayland), PipeWire |
| Mixer | WASAPI | PipeWire (via pipewire-pulse) |
| Virtual microphone | Steam Streaming Microphone | built in: **Raku-Mikrofon** |
| Soundboard into the mic | Soundpad | built in |
| Screenshots and uploads | ShareX | grim, slurp, wf-recorder, tesseract, hyprpicker; uploads to Nextcloud or your own command |
| Equalizer | Equalizer APO | not yet |
| Start with the system | registry (Run key) | systemd user service |

Both versions share the same tablet app, web interface and protocol.

## Getting started

### Windows

You need [Rust](https://rustup.rs) and [Node.js](https://nodejs.org).

    git checkout main
    node android/build.mjs
    cargo build --release
    target\release\raku-deck.exe

Optional: Steam (for the virtual microphone), Soundpad, ShareX, Equalizer APO, OBS.

### Linux

    sudo pacman -S --needed rustup nodejs wtype playerctl wl-clipboard xdg-utils grim slurp \
        wf-recorder tesseract tesseract-data-eng hyprpicker ffmpeg
    rustup default stable

    git checkout linux
    node android/build.mjs
    cargo build --release
    target/release/raku-deck

PipeWire with `pipewire-pulse` is required. If a tool is missing, Raku Deck tells you which package to install
and keeps running.

### Both

The order matters: the APK is embedded in the program, which offers it for download. A built APK is already in
the repository, so `node android/build.mjs` is only needed after changing the app or `web/` (see Android app).

The control page opens on the PC. **⚙ > System > Connect tablet** shows two QR codes: code 1 installs the app on
the tablet, code 2 is scanned in the app.

Without a QR code: tap **Search the network** in the app and pick your PC. The PC then asks **Allow / Decline**
(if the PC page is closed, Raku Deck opens it). Discovery uses UDP port 7271 and only reveals the name and port,
never the key. Only one request can be open at a time; after a denial the device waits 10 seconds.

## Using it

Create buttons on the PC with the pencil ✏️ in the top right; right-click a button to edit it directly. The editor
has a live preview, actions grouped with search, and can record key combos. Settings (⚙) have a search across
all sections.

In edit mode you can drag buttons to any slot, on the tablet too. The **Folder** action turns a button into its
own menu: drag buttons onto it to put them inside, tap it to open it.

### Virtual microphone and bleeping

Hold the **Bleep** button to cover what you say. Without a virtual microphone, your microphone is simply muted
while you hold it.

With a virtual microphone, your voice runs through Raku Deck with a short delay, so the bleep also covers what you
said just before pressing. Select the virtual microphone in Discord, OBS and games:

- **Windows:** turn on **Settings > Bleep > Raku microphone** and pick
  “Microphone (Steam Streaming Microphone)”. It comes with Steam Remote Play.
- **Linux:** Raku Deck creates **“Raku-Mikrofon”** itself while **Bleep > Raku microphone** or
  **Soundboard > Play into the Raku microphone** is on, and removes it when it quits. Sounds go in with 6 dB of
  headroom so they don't clip next to your voice. With bleeping off, your voice passes through without delay.

Nothing is recorded; the delay only lives in memory.

### Soundboard

Put mp3, wav, ogg, flac or m4a files in the `sounds` folder; they show up by themselves. On Windows, Soundpad plays
them into your microphone. On Linux, Raku Deck does it itself.

### Clipboard and screenshots

**Paste text** types a saved text into the active window. A **clip slot** remembers what you just copied when you
hold it, and pastes it when you tap it (text only). Saved clip slots are stored unencrypted on the PC and never sent to the
tablet.

Screenshots, screen recordings, GIFs, text recognition and color picking are available as button actions.
Windows uses ShareX. On Linux, pictures go to `~/Pictures/Screenshots` and to the clipboard, and uploads go to one
of these (**Settings > OBS and clips**, PC only):

- **Nextcloud:** click **Connect to Nextcloud** and sign in in your browser. Raku Deck never sees your password;
  it gets an app password that you can revoke in Nextcloud at any time. It is kept in your keyring (GNOME Keyring,
  KWallet) or, without one, in `deck.json`. Files go to the folder you pick (default `Raku Deck`), the share link
  to the clipboard.
- **Upload command:** a program or script of your own. It gets the file path as its last argument, and whatever
  it prints ends up in the clipboard as the link. Keep credentials in your script, not in Raku Deck.

**Settings > Deck > Ready-made folders** creates folders for both.

### OBS and clips

Raku Deck connects to OBS through the built-in obs-websocket (v5). It reads the port and password from the OBS
settings, so there is nothing to set up besides **Tools > WebSocket Server Settings > Enable** in OBS. On Linux
the OBS page says why it isn't connected (OBS closed, WebSocket off, password rejected), and on the PC
**Turn on the OBS WebSocket for me** switches it on (with a generated password) while OBS is closed.

**Save OBS clip** keeps the last 15 s, 30 s, 1 min or 3 min as an MP4 in the OBS recording folder
(`Clip YYYY-MM-DD HH-MM-SS (30 s).mp4`). As soon as the deck has a clip button, it sets the OBS replay buffer to
3 minutes and starts it. The clip is trimmed without re-encoding and then uploaded (ShareX on Windows, your upload
command or Nextcloud on Linux). You can turn the upload off in **Settings > OBS and clips**.

**Toggle OBS Virtual Camera** turns the OBS virtual camera on and off; the button lights up while it runs.

## Android app

`android/build.mjs` builds the APK without Android Studio or Gradle. On first run it downloads about 400 MB of
freely licensed tools (JDK, aapt2, r8, apksig, Android classes, ZXing) to `%LOCALAPPDATA%\raku-deck-build` on
Windows or `~/.cache/raku-deck-build` on Linux. After that a build takes seconds.

To ship an update, raise `VERSION.code` in the build script, then build the program. From version 1.3 on, the app
shows **Update app** when it connects, downloads the new APK from the PC and hands it to the Android installer.

The app shows the interface from its APK, so changes to `web/` only reach the tablet with a new APK.

`android/signing/` holds the signing key. It is not part of the repository. Keep it safe and private: Android only
accepts updates signed with the same key, otherwise the app has to be reinstalled. When moving between Windows and
Linux, copy this folder along. On Linux the build script stops if the key is missing;
`node android/build.mjs --neuer-schluessel` creates a new one only when you ask for it.

## Data

| | Windows | Linux |
|---|---|---|
| Folder | `%APPDATA%\raku-deck` | `~/.local/share/raku-deck` |

- `deck.json`: buttons, port, secret key (on Linux also the upload command and the Nextcloud account). To change
  the key, edit the file while Raku Deck is closed. On Linux only you can read it.
- `sounds`: files for the soundboard
- `images`: button images. Unused ones are deleted at startup.
- `clips.json`: clip slots
- Windows only: `eq-backup`, a copy of the Equalizer APO `config.txt` before the first change of each session

A `deck.json` from Windows can be copied to Linux. Device choices are reset to the default device there.

## Security

Anyone with the key can trigger and hide the saved buttons, choose devices and change settings. Creating new
buttons, starting arbitrary programs, sending key combos, changing the upload command or Nextcloud and editing
the OBS settings only work from the PC itself. The connection is unencrypted HTTP, so only use it on your own network.

## Development

- `web/`: interface, embedded in the program and the APK
- `web/i18n.js`: translations; `node check-i18n.mjs` reports missing texts
- `android/`: Android shell with QR scanner (Java) and build script
- `src/`: the server in Rust (axum, tokio). `main.rs` holds the web server and configuration; the other modules
  are listed at the top of each file.

For testing, these environment variables help: `RAKU_DATA` (data folder), `RAKU_BIND` (address to listen on),
`RAKU_NO_BROWSER` (don't open the browser). Windows also has `RAKU_EQ_DIR` and `RAKU_SOUNDPAD_PIPE`, Linux has
`RAKU_AUTOSTART_DIR`.

Tests that need real devices are marked `#[ignore]`. On Linux they run with
`cargo test -- --include-ignored --test-threads=1` and briefly create PipeWire devices.

## License

Raku Deck is free software under the [GNU General Public License v3.0](LICENSE). You may use, study, change and
share it; if you distribute a changed version, its source code must be released under the same license.
