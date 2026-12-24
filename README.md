# Wi-Fi Share

Fast, lightweight desktop application for transferring files from a PC to a phone over local Wi-Fi using a QR code — no mobile app required. Built with **Rust**, **wgpu 30**, **winit 0.30**, and real **Liquid Glass** WGSL shaders (`liquid-rust`).

## Features

- **Instant QR Code Sharing**: Pick any file and scan the generated QR code with your phone camera to download it directly over your local Wi-Fi network.
- **Real Liquid Glass UI**: Powered by `liquid-rust` (`wgpu 30`) with Snell's law refraction, blur pyramid caching, specular rims, and spring physics.
- **Built-in File Explorer**: Integrated dark-glass file browser with a quick-access sidebar (`Desktop`, `Downloads`, `Documents`, `Pictures`, `Videos`, and drives), left-aligned rows with file sizes, hover highlights, and mouse-wheel scrolling.
- **Custom Title Bar**: Frameless window with a translucent drag area, settings button (`⚙`), minimize, maximize/restore, and close controls.
- **Live Downloader Tracking**: Shows the device type (`iPhone`, `iPad`, `Samsung`, `Xiaomi`, `Pixel`, `Android`, `Mac`, `Windows`, `Linux`) and IP address of everyone who downloads the file.
- **Persistent HTTP Server**: Switch shared files seamlessly without restarting the server or losing the QR code (with automatic fallback to a free port if `8080` is busy).
- **Tabbed Settings Panel** (auto-saved to `%APPDATA%\wifi-share\config.txt`):
  - **App**: FPS limit (`30` / `60` / `Unlimited`), glass spring physics (`On` / `Off`), language (`English` / `Українська` / `Русский`).
  - **File Transfer**: Real transfer buffer size (`64 KB` / `256 KB` / `1 MB` / `4 MB` via `BufReader`), parallel multi-threaded downloads (`On` / `Off`).
  - **Customization**: Background animation toggle (reuses the cached blur pyramid when disabled), glass theme (`Dark` / `Light`), background color presets (`Ocean`, `Violet`, `Emerald`, `Obsidian`), and wallpaper image picker.
- **Multi-language Support**: English (default), Ukrainian, and Russian.
- **Responsive Mobile Web Page**: Phones see a matching Liquid Glass download page with the file name, formatted size, and a direct download button.

## Requirements

- **Rust** `1.99+` (Edition 2024)
- **Windows** with a GPU supporting **Vulkan** or **OpenGL ES**

## Build & Run

```powershell
cargo run
```

Build an optimized standalone release executable (no console window on Windows):

```powershell
cargo build --release
```

Output: `target\release\wifi-share.exe`

## Usage

1. Launch **Wi-Fi Share**.
2. Click **Choose file** and pick a file using the built-in file explorer.
3. Scan the QR code with your phone (on the same Wi-Fi network) and tap **Download**.
4. The right panel shows every device that downloaded the file.

> **Windows Firewall Note:** On the first run, allow access on your **Private network** so your phone can connect to the PC.
