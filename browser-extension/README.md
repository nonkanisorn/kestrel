# Kestrel Browser Extension (MV3)

Supports **Chrome / Brave**, **Firefox**, and **Safari (macOS)**.

## Pairing
1. Open the **Kestrel** desktop app -> **Security & Pairing**.
2. Copy the 256-bit Bearer Token.
3. Click the **Kestrel Companion** extension icon, paste the token, and click **Save**.

## Installation

### Chrome / Brave
1. Open `chrome://extensions` (or `brave://extensions`).
2. Enable **Developer mode**.
3. Click **Load unpacked** and select this `browser-extension/` directory.

### Firefox
1. Open `about:debugging#/runtime/this-firefox`.
2. Click **Load Temporary Add-on...** and select `browser-extension/manifest.json`.

### Safari (macOS)
Safari requires wrapping the Web Extension in a macOS app bundle using Xcode:
1. Install **Xcode** from the Mac App Store (Command Line Tools alone do not include `safari-web-extension-converter`).
2. Convert and open in Xcode:
   ```bash
   xcrun safari-web-extension-converter browser-extension/ \
     --project-location ./safari-build \
     --app-name "Kestrel Safari"
   ```
3. Build & Run the `Kestrel Safari` target in Xcode.
4. In Safari: **Settings -> Developer -> Allow Unsigned Extensions** (if not code-signed), then enable **Kestrel Companion** under **Settings -> Extensions**.
5. Because Safari does not implement `browser.downloads`, use **Right-Click -> Download with Kestrel** on links/videos or click the toolbar icon to send detected `.m3u8` streams.
