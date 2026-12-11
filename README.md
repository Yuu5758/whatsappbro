<div align="center">
  <img src="assets/whatsappbro.png" alt="WhatsappBro logo" width="96" height="96">
  <h1>WhatsappBro</h1>
  <p><strong>A fast, lightweight native WhatsApp desktop client built with Rust and egui.</strong></p>
  <p>
    <a href="https://github.com/Yuu5758/whatsappbro"><img src="https://img.shields.io/badge/Platform-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-22c55e?style=flat-square" alt="Windows, macOS, and Linux"></a>
    <img src="https://img.shields.io/badge/License-MIT-blue?style=flat-square" alt="MIT License">
    <img src="https://img.shields.io/badge/Built%20with-Rust%20%2B%20egui-f97316?style=flat-square" alt="Built with Rust and egui">
  </p>
</div>

<p align="center">
  <img src="assets/screenshots/chat.jpg" alt="WhatsappBro dark mode workspace showing navigation rail, chat list, group conversation, and embedded music bar">
</p>

## Overview

**WhatsappBro** is an independent, native WhatsApp client focused on speed, visual polish, and privacy. It replaces heavy browser engines with pure Rust UI rendering (`egui` + `eframe`) and connects directly via [whatsapp-rust](https://github.com/oxidezap/whatsapp-rust) as a linked companion device.

- **No Electron or Chromium:** low memory footprint, instant startup, and responsive scrolling even across large chat histories.
- **Refined Translucent UI:** frosted-glass panels, rounded message tails, clean light/dark palettes, custom wallpapers, and smooth fade transitions.
- **Encrypted Local Archive:** conversations, contacts, and sync keys live in a local SQLCipher-encrypted database protected by your OS keyring.
- **Strict Privacy & Account Safety:** zero telemetry, zero third-party message forwarding, and strictly for interactive personal messaging (no bots, scraping, or automation).

---

## Features

- **Messaging & Media**
  - Text formatting, quoted replies, emoji picker, reactions, pinned messages, edits, and delete-for-me / delete-for-everyone sync.
  - Full-bleed edge-to-edge photos and videos inside bubbles with adaptive image-matched tails, motion photos, animated & sound stickers, GIFs, documents, location sharing, interactive lists/buttons, and polls.
  - Optimistic in-chat upload bubbles with live progress indicators when sending images, videos, or files.
  - Instant message search across conversations, plus voice messages with waveform playback and recording.
- **Status / Story & Download Story**
  - Dedicated **Updates** tab to view contacts' 24-hour status rings and post text, photo, or video status updates.
  - Fullscreen story viewer with video autoplay, pause/mute controls, emoji reactions, inline replies, and one-click **Download** to save story photos and videos directly to your computer.
- **Meta AI & Muse AI**
  - Dedicated **Meta AI** sidebar tab unifying **Meta AI** and **Muse AI** personal assistants in one searchable list.
  - Full support for Muse AI and Meta AI conversations, rich formatted responses, real assistant profiles/avatars, and media replies.
- **Built-in Music Player**
  - Integrated native music player right inside WhatsappBro with a compact mini-player bar while chatting and a full-screen now-playing view featuring album art and live synced lyrics.
- **Voice & Video Calls**
  - 1:1 and group voice/video calls powered by `whatsapp-rust` VoIP with built-in WebRTC AEC3 software echo cancellation, noise suppression, and live camera capture.
- **Organization & Multi-Account**
  - Link and switch between multiple WhatsApp accounts from a single window, each isolated in its own encrypted storage directory.
  - Filter tabs (`All`, `Unread`, `Private`, `Favorites`, `Groups`, `Channels`), starred messages, archived chats, locked chats, and optional app lock.
- **Desktop Integration**
  - Native system notifications, system tray icon with unread badge counter, DPI-scaled Windows taskbar badge overlay, and configurable custom title bars.

---

## Screenshots

### Meta AI & Muse AI

| Meta AI | Muse AI |
| :---: | :---: |
| ![Meta AI](assets/screenshots/meta-ai.jpg) | ![Muse AI](assets/screenshots/muse-ai.jpg) |

### Status (Story) & Download Story

| Status Updates | Fullscreen Story Viewer & Download |
| :---: | :---: |
| ![Status Updates](assets/screenshots/status-updates.jpg) | ![Download Story](assets/screenshots/status-viewer-download.jpg) |

### Built-in Music Player

<p align="center">
  <img src="assets/screenshots/music-player.jpg" alt="WhatsappBro built-in Music player with synced lyrics and translation">
</p>

---

## Quick Start

### Link Your Account

1. Launch **WhatsappBro**.
2. On your phone, open **WhatsApp** → **Settings** → **Linked Devices** → **Link a Device**.
3. Scan the QR code shown in WhatsappBro (or use **Link with phone number**).

Your recent messages sync from your phone into the local encrypted archive. Keeping WhatsappBro running keeps your local history complete across devices.

### Build from Source

Requires the latest stable **Rust** toolchain (`rustup`).

#### Windows
- Visual Studio Build Tools (MSVC C++ toolchain)
```powershell
git clone https://github.com/Yuu5758/whatsappbro.git
cd whatsappbro
cargo build --release
.\target\release\whatsappbro.exe
```

#### macOS
- Xcode Command Line Tools (`xcode-select --install`)
```bash
git clone https://github.com/Yuu5758/whatsappbro.git
cd whatsappbro
cargo build --release
./target/release/whatsappbro
```

#### Linux (Debian / Ubuntu)
```bash
sudo apt-get update
sudo apt-get install -y \
  libxkbcommon-dev libwayland-dev libgl1-mesa-dev \
  libasound2-dev libpipewire-0.3-dev clang libclang-dev cmake perl

git clone https://github.com/Yuu5758/whatsappbro.git
cd whatsappbro
cargo build --release
./target/release/whatsappbro
```

---

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Ctrl` + `K` / `Cmd` + `K` | Jump to a chat |
| `Ctrl` + `F` / `Cmd` + `F` | Search messages in current chat |
| `Ctrl` + `Shift` + `L` | Lock app immediately (when app lock is enabled) |
| `Enter` / `Shift` + `Enter` | Send message / insert new line |
| `Ctrl` + `V` / `Cmd` + `V` | Paste image or file from clipboard |

---

## Credits & License

- Customized and maintained by [**Yuu5758**](https://github.com/Yuu5758).
- Protocol implementation powered by [whatsapp-rust](https://github.com/oxidezap/whatsapp-rust).
- Licensed under the MIT License.

> **Disclaimer:** WhatsappBro is an unofficial open-source client and is not affiliated with, endorsed by, or connected to WhatsApp LLC or Meta Platforms, Inc.
