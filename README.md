# nocast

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
- Go to URL opens a green bar with `opt+cmd+l`. Type or paste an address and press Return to open it in your configured browser. It opens the exact address without scanning tabs. Bare domains use HTTPS and loopback addresses such as `localhost:3000` use HTTP unless you specify a scheme. Only HTTP and HTTPS addresses without embedded credentials are accepted. Escape or the same shortcut dismisses the bar. Use `go-to-url ctrl+opt+l` to rebind it or `go-to-url off` to disable it. If you explicitly set `browser-tabs opt+cmd+l`, change it to `browser-tabs opt+cmd+b` to free the shortcut.
- YouTube search: `opt+cmd+y` opens the search bar with a thin red border. Type and press return: if a youtube.com tab is open in your browser, it loads the results there and brings it to the front; otherwise it opens them in a new tab. Escape closes. Change the hotkey with a line like `youtube-search ctrl+opt+y`, or turn it off with `youtube-search off`. Your own app or website hotkeys take precedence.
- The regular launcher opens as a single search field. Type an app name, page title, or URL, or press Down to browse everything. The list includes open tabs across the configured browser’s windows, running apps, and your configured apps and websites. Use the arrow keys or Tab to choose a result and Return to switch. Escape dismisses the bar. Option-Delete closes a selected tab. Type `?` and press Return to edit the config.
- Set `launcher` to change the main shortcut. `opt+cmd+b` opens a separate blue switcher with browser pages first, then running apps and their windows. J or Down moves down, K or Up moves up, and Return focuses the selection. Press D to close the highlighted tab or window, or quit a highlighted app normally. App icons come from macOS. Page icons load from the site and use a globe when unavailable. Listing individual windows uses macOS window-control permission. Set `browser-tabs ctrl+opt+l` to change it or `browser-tabs off` to disable it.
- `full` fills the screen except the menu bar and Dock. `next` moves the window to the next display, keeping its relative size and position.

Logs: `~/Library/Logs/nocast.log` (errors only). Add a line `debug` to the config to log every step, and watch it live with `open -a Console ~/Library/Logs/nocast.log`.

## How it works

The Rust code is in `src/`. A file watcher reloads the config on save. The launcher ranks results when the query or data changes and shares the last switcher snapshot while it refreshes in the background. nocast registers the configured global shortcuts with macOS, so the launcher can work before you approve window control. Window moves use the Accessibility API. GitHub Actions builds and signs (ad-hoc) on each push to `main` and publishes a release.
