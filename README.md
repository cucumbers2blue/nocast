# Nocast 0.2.0

A tiny app launcher and window manager for macOS. One small background app, no Dock icon, no settings window, one text file for config.

## Install / update

```sh
curl -fsSL https://raw.githubusercontent.com/cucumbers2blue/nocast/main/install.sh | sh
```

Then:

1. Window shortcuts need permission to control the apps you move or resize. In System Settings > Privacy & Security, use **System & App Protection Override** on macOS 27.3 or later and **Accessibility** on earlier versions. If offered **Choose Apps**, select the apps whose windows you want to manage. You may need to approve access again after updates. Websites ask separately to control Safari, Chrome, or Helium.
2. If you use `cmd+space`, turn off Spotlight's shortcut in System Settings > Keyboard > Keyboard Shortcuts > Spotlight.

Uninstall:

```sh
curl -fsSL https://raw.githubusercontent.com/cucumbers2blue/nocast/main/install.sh | sh -s uninstall
```

## One launcher

Press **⌘Space** to see live tabs and running apps immediately. Use ↑, ↓, Tab or Shift-Tab to navigate. Return focuses the selection. Escape or ⌘Space dismisses the panel.

- A tab replaces its browser and browser window. A single-window app has one row searchable by both app and window title. Multiple windows get separate rows. Finder only appears for actual folder windows.
- Type the beginning of a title, app name, configured shortcut name or saved domain. Matching ignores case and never skips letters or starts mid-word. An open site inherits its saved name and shortcut. Unconfigured addresses are never added to autocomplete or history.
- Type or paste a web address and press Return. A domain can focus an existing page on that site. A specific path or query targets that page. If there is no match, the configured browser opens it. Bare domains use HTTPS and loopback addresses default to HTTP. Browser Automation access is needed to detect open tabs.
- When there is no local match or valid address, **Ask ChatGPT** appears. Return opens a [new draft in the running ChatGPT desktop app](https://learn.chatgpt.com/docs/app/commands). Press Return in ChatGPT to send it. If the desktop app is closed, **Web** opens ChatGPT in the configured browser with a web search hint. The web URL includes your question and may submit it immediately or appear in browser history. Nocast does not send keystrokes, use the clipboard for handoff, or append text to an existing chat.
- Ctrl-X or Option-Delete closes the highlighted tab or window, or requests a normal quit for a running app. Saved shortcuts are unaffected. Command-X still cuts text. Type `?` and press Return to edit the config.
- Site icons come from the site's own origin. A globe appears while loading or when no icon is available. Native app icons come from macOS.

The former `browser-tabs` and `go-to-url` settings are ignored. Neither ⌥⌘L nor ⌥⌘B is reserved by the launcher.

## Config

`~/.config/nocast.conf` is created on first run. Changes apply as soon as you save.

```
launcher   cmd+space

Safari      opt+j
Notes       opt+k
Reminders   opt+l
Logic Pro

Gmail      https://mail.google.com   opt+g
GitHub     https://github.com

full    opt+up
left    opt+left
right   opt+right
next    opt+cmd+up
```

- Apps: the app name (or a full path to a .app), optionally followed by a hotkey. Without a hotkey, the app is only found by searching.
- Modifiers: `cmd`, `opt`, `ctrl`, `shift`. Keys: `a`–`z`, `0`–`9`, `space`, `up`, `down`, `left`, `right`, `return`, `tab`, `escape`, `f1`–`f12`, punctuation.
- An app hotkey opens the app, or hides it if it's already in front.
- Websites: a name, the address, and an optional hotkey. If a Safari tab already has the site open (any page under that address), nocast switches to it; press again to cycle through matching tabs. Otherwise it opens a new tab. The first time, macOS asks to let nocast control Safari.
- Browser: `browser chrome` selects Google Chrome and `browser helium` selects Helium for websites, YouTube search, and the tab list. `browser safari` is the default.
- YouTube search: `opt+cmd+y` opens the search bar with a thin red border. Type and press return: if a youtube.com tab is open in your browser, it loads the results there and brings it to the front; otherwise it opens them in a new tab. Escape closes. Change the hotkey with a line like `youtube-search ctrl+opt+y`, or turn it off with `youtube-search off`. Your own app or website hotkeys take precedence.
- `full` fills the screen except the menu bar and Dock. `next` moves the window to the next display, keeping its relative size and position.

Logs: `~/Library/Logs/nocast.log` (errors only). Add a line `debug` to the config to log every step, and watch it live with `open -a Console ~/Library/Logs/nocast.log`.

## How it works

The Rust code in `src/` uses AppKit, native Apple Events and Accessibility. The panel renders cached results first and refreshes tabs and windows on separate serial queues. File notifications reload the config without idle polling. Favicon requests use an ephemeral URL session with cookies disabled and no credentials. ImageIO produces thumbnails up to 40 pixels on a background queue. Nocast caches up to 128 icons in memory and up to 128 PNGs in `~/Library/Caches/com.github.cucumbers2blue.nocast/favicons`. Disk entries use hashed origins and expire after seven days. No page paths, queries or tab titles are saved with them. No browser helper process is needed.

Run `cargo test --locked` and `cargo build --release --locked` on macOS. The install script downloads the latest published release. The app and release workflow read the version from `Cargo.toml`. Bump it and update `Cargo.lock` for each new release on `main`.
