<p align="center">
  <img src="tauri/icons/128x128.png" width="96" alt="">
</p>

<h1 align="center">OpenPres</h1>

<p align="center">
  Lyrics, Bible, media and the livestream for Sunday services and events, from one place.<br>
  <a href="https://nathandsanta.github.io/OpenPres/">Website</a> ·
  <a href="https://github.com/NathanDSanta/OpenPres/releases/latest">Download</a> ·
  <a href="docs/">Documentation</a>
</p>

![The OpenPres dashboard: songs, what's on the main screen, the slide controls, audio buses, props and timers](https://raw.githubusercontent.com/NathanDSanta/OpenPres/gh-pages/img/dashboard.webp)

OpenPres is presentation software for churches and events. It runs on the computer connected
to the screens, and everyone else manages it from their own computer or tablet: the person on
lyrics, the one on the stream, the one on sound. Each sees what their job needs. Everything
runs on your own network: no account and no subscription.

It runs on Windows and Linux.

## What it does

- **Songs.** Each song is split into verses, choruses and bridges, coloured by part. Put them
  in any order for this Sunday, keep several arrangements, and build the service's playlist.
  Import songs from text, or from other programs with import templates. You can edit the
  words while presenting: what's live stays until you move on.
- **The Bible.** Type a reference ("John 3:16", "Juan 3:16") or browse book and chapter. Show
  one version, or two side by side. The King James Version (1769), the Reina-Valera Antigua
  (1909) and the Cornilescu Bible (1924) come with it, and you can import others. Keep a
  history and lists of the passages for the sermon.
- **Livestream.** Stream to YouTube or record. The stream has its own screen, so it can show
  a camera with the lyrics as a lower third while the room sees them full screen. Cameras and
  capture cards are video inputs.
- **Screens.** The main screen, the livestream and the stage display are virtual screens, each
  with its own designs and layers (lyrics, Bible, media, cameras, announcements, props). Drag a
  virtual screen onto a monitor or projector to show it there. Screen presets switch a
  screen's layers in one click, and clear groups take several layers off at once.
- **Themes.** Place text, shapes, the clock and media where you want them, with their fonts,
  colours and backgrounds. New installs start with ready-made designs.
- **Media, audio and timers.** Images, videos and audio with playlists; mixer buses with gain,
  faders and meters (the stream takes the bus you choose); countdowns and timers to the start
  or end of the service.
- **Translation.** An interpreter speaks into a microphone; people hear the translation on
  their phones with the OpenPres Translation app. Spanish for now; automatic translation later.
- **Stream Deck.** A plugin for Elgato's Stream Deck app and [OpenDeck](https://github.com/nekename/OpenDeck):
  slides, Bible passages, props, cameras, media, timers and the stream on buttons
  ([OpenPres-SD](https://github.com/NathanDSanta/OpenPres-SD)).
- **Automatic updates.** Installed copies update from this repository's releases, by
  themselves when nothing is live if the admin turns that on. See [docs/UPDATES.md](docs/UPDATES.md).

<table>
  <tr>
    <td width="50%"><img src="https://raw.githubusercontent.com/NathanDSanta/OpenPres/gh-pages/img/songs.webp" alt="A song's verses and chorus, coloured by part"></td>
    <td width="50%"><img src="https://raw.githubusercontent.com/NathanDSanta/OpenPres/gh-pages/img/bible.webp" alt="John 3:16 in the King James Version and the Reina-Valera Antigua, side by side"></td>
  </tr>
  <tr>
    <td><img src="https://raw.githubusercontent.com/NathanDSanta/OpenPres/gh-pages/img/stream.webp" alt="The stream page with the Bible passage as a lower third over a camera"></td>
    <td><img src="https://raw.githubusercontent.com/NathanDSanta/OpenPres/gh-pages/img/themes.webp" alt="The theme editor"></td>
  </tr>
</table>

<sub>The screenshots come from a simulated session: public-domain hymns and Bibles, and test
pictures in place of real cameras.</sub>

## How it works

OpenPres is a few programs, each in its own repository with its own releases:

| Program | Repository | What it does |
|---|---|---|
| **The server** | this one | Runs on the computer connected to the screens, in the background (a tray icon, no main window), and does everything: the screens, the stream, the songs and media, audio, translation. |
| **OpenPres Manager** | [OpenPres-M](https://github.com/NathanDSanta/OpenPres-M) | What everyone opens. It finds servers on the network by itself, or takes an address, and opens the chosen server's interface. A tablet can open the server's address in its browser instead (the server serves the same interface). |
| **Stream Deck plugin** | [OpenPres-SD](https://github.com/NathanDSanta/OpenPres-SD) | OpenPres on Stream Deck buttons. |
| **Viewer app** | [OpenPres-V](https://github.com/NathanDSanta/OpenPres-V) | Android: watch a screen, hear a bus. |
| **Translation app** | [OpenPres-T](https://github.com/NathanDSanta/OpenPres-T) | Android: hear the translation. |

On Windows, the server's installer asks whether this computer is a server, and offers to
install the Manager and the Stream Deck plugin ([docs/WINDOWS-INSTALLER.md](docs/WINDOWS-INSTALLER.md)).
Elsewhere, install the Manager from its releases. The Manager's server list changes the
choice later ("Use it as a server" / "Stop using it as a server").

Each person chooses a **mode**: Livestream, Stage, Jack of all trades or Admin. Each mode has
its own dashboards, made of widgets you arrange yourself. The general settings stay with the
Admin.

## Download

The [latest release](https://github.com/NathanDSanta/OpenPres/releases/latest) has the server
for each computer, named `OpenPres-<version>-<system>-<processor>`:

| Computer | File |
|---|---|
| Windows 10/11 | `…-Windows-x64-Setup.exe` (installer) or `…-Windows-x64.msi` (for IT deployment) |
| Windows on ARM | `…-Windows-ARM64-Setup.exe` or `…-Windows-ARM64.msi` |
| Linux, 64-bit PC | `…-Linux-x64.AppImage` (any distribution), `.deb` (Debian, Ubuntu, Mint) or `.rpm` (Fedora, openSUSE) |
| Linux on ARM (e.g. Raspberry Pi 5) | `…-Linux-ARM64.AppImage`, `.deb` or `.rpm` |

The AppImage runs on distributions from 2022 on (glibc 2.35 or newer: Ubuntu 22.04, Debian 12,
Fedora 36, Arch and the ones built on it). Every release also has `SHA256SUMS.txt` with the
checksum of each file. The Manager, the
plugin and the apps are in their repositories' releases.

The installers aren't code-signed yet: Windows may show a SmartScreen warning (**More info →
Run anyway**).

## Documentation

| Document | What it covers |
|---|---|
| [docs/GLOSSARY.md](docs/GLOSSARY.md) | The words OpenPres uses: one for each thing |
| [docs/TRANSLATION.md](docs/TRANSLATION.md) | Live translation: language tracks phones listen to |
| [docs/FILES.md](docs/FILES.md) | Where OpenPres keeps its settings, data and log files |
| [docs/UPDATES.md](docs/UPDATES.md) | How the server updates, automatic updates and the beta program |
| [docs/WINDOWS-INSTALLER.md](docs/WINDOWS-INSTALLER.md) | The Windows installer's pages (server, other programs) and the tray icon |
| [docs/RELEASING.md](docs/RELEASING.md) | Branches, versions, and how releases are made |

## Building from source

You need [Node.js](https://nodejs.org) (LTS), [Rust](https://rustup.rs) (stable) and
[Tauri's prerequisites](https://v2.tauri.app/start/prerequisites/) for your system. On
Debian or Ubuntu:

```sh
sudo apt-get install libwebkit2gtk-4.1-dev build-essential curl wget file libssl-dev \
  libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev pkg-config libudev-dev \
  libasound2-dev gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
  gstreamer1.0-plugins-bad gstreamer1.0-libav gstreamer1.0-gl
```

Then:

```sh
npm ci
npm run tauri build    # installers for this computer, in tauri/target/release/bundle/
```

It downloads a static ffmpeg into `tauri/binaries/` first (`npm run ffmpeg`), which ships next
to the server, and the newest Manager's web build into `tauri/manager-web/`
(`npm run manager-web`), which the server serves and shows in its own windows. To try a
Manager you're changing, build it in your OpenPres-M checkout and copy it in:
`node tauri/scripts/fetch-manager.mjs --force --from ../OpenPres-M/dist`.

To work on both at once: `npm run dev` in OpenPres-M (the interface on port 5173), then
`npm run tauri dev` here (the server's windows load it from there); open
http://localhost:8787 or the Manager to use it.

The checks that run on every pull request:

```sh
node --test scripts/release/lib.test.mjs   # release scripts
(cd tauri && cargo test --lib)             # server and API
```

### Where things are

| Folder | What's in it |
|---|---|
| `tauri/` | The server (Rust, Tauri 2): the API, screens, stream, audio, translation, devices, updates |
| `scripts/release/` | Versioning, release notes, file names and the update manifest |
| `docs/` | Documentation |

## Contributing

`develop` is the default branch. Changes go in through pull requests into `develop`, with a
[Conventional Commit](https://www.conventionalcommits.org) title (`feat: …`, `fix: …`,
`docs: …`). Betas are released from `develop` by themselves once enough has changed; stable
releases only when asked. See [docs/RELEASING.md](docs/RELEASING.md).

Bugs and ideas: [open an issue](https://github.com/NathanDSanta/OpenPres/issues).

## License

OpenPres is free software, released under the GNU General Public License, version 3 or (at your
option) any later version. The full text is in [LICENSE](LICENSE).

```text
OpenPres: lyrics, Bible, media and the livestream for services and events.
Copyright (C) 2026  NathanDSanta

This program is free software: you can redistribute it and/or modify
it under the terms of the GNU General Public License as published by
the Free Software Foundation, either version 3 of the License, or
(at your option) any later version.

This program is distributed in the hope that it will be useful,
but WITHOUT ANY WARRANTY; without even the implied warranty of
MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
GNU General Public License for more details.

You should have received a copy of the GNU General Public License
along with this program.  If not, see <https://www.gnu.org/licenses/>.
```
