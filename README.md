# VoiceKey

Hold a key, speak Dutch or English, release. The text is typed into whatever window you're in.

VoiceKey is fully offline: no account, no cloud, nothing leaves your computer.

## Download

Get the latest version from the [releases page](https://github.com/volkyyuksel91/voicekey/releases/latest):

- **Mac:** the `.dmg` file. Apple silicon only (M1 or newer). Intel Macs are not supported yet.
- **Windows 10/11:** the `-setup.exe` file.

The installer is large (about 1.7 GB) because the speech model is included. That's what lets it work without internet.

## First launch

### Mac

The app isn't signed with an Apple developer certificate, so macOS blocks it the first time.

1. Open the `.dmg` and drag VoiceKey to Applications.
2. Try to open it. macOS will refuse.
3. Go to **System Settings → Privacy & Security**, scroll down, and click **Open Anyway**.
4. Grant **Microphone** and **Accessibility** permissions when asked. Accessibility is needed to paste the text into other apps.

If macOS says the app is "damaged", open Terminal and run:

```
xattr -cr /Applications/VoiceKey.app
```

Then try again.

### Windows

SmartScreen will show a warning. Click **More info**, then **Run anyway**.

## How to use

VoiceKey lives in the menu bar (Mac) or system tray (Windows).

1. Click into any text field.
2. Hold **Ctrl+Shift+Space** (you can change this in Settings).
3. Speak.
4. Release. Your words appear.

It also works with foot pedals or macro buttons that send a key such as F13.

## Languages

In Auto mode, VoiceKey picks between Dutch and English for each recording. You can lock it to one language in Settings.

## Models

VoiceKey comes with Whisper **large-v3-turbo**: fast and accurate.

For maximum accuracy, download `ggml-large-v3-q8_0.bin` from the release page and load it via **Settings → Import model…**. It's slower, especially on Windows PCs without a strong CPU.

## Privacy

There is no network code in the app. Audio is processed in memory and never saved.

## Building from source

You need Rust, Node.js and cmake (plus libclang on Windows).

1. Put a ggml Whisper model in `src-tauri/resources/models/` (the release build uses `ggml-large-v3-turbo.bin`).
2. Run:

```
npm install && npm run tauri build
```

Releases are built by GitHub Actions whenever a `v*` tag is pushed.
