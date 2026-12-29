<p align="center">
  <img src="assets/logo.png" width="128" alt="Kipimo icon">
</p>

<h1 align="center">Kipimo</h1>

<p align="center">
  A free, open-source alternative to CleanMyMac for the Mac menu bar, written in Rust.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-15%2B%20·%20Apple%20silicon-1c1c1e?logo=apple" alt="macOS 15 or later on Apple silicon">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-1c1c1e" alt="License: GPL-3.0-or-later"></a>
</p>

<p align="center">
  <a href="https://github.com/piedol/kipimo/releases/latest/download/Kipimo-macOS-arm64.dmg"><img src="assets/readme/download-mac.svg" height="56" alt="Download for Mac"></a>
</p>

<p align="center">
  <img src="docs/images/showcase.png" width="880" alt="Kipimo's menu bar panel next to its Uninstall window">
</p>

Kipimo's menu bar panel shows free disk space, memory pressure, battery charge and power draw, CPU load and temperature, network speed, and the batteries of your Bluetooth devices. The tools clear out caches and logs, find duplicates and look-alike photos, show what is filling your disk, uninstall apps together with the files they leave behind, keep your apps up to date, turn off what starts automatically, and clear what your browsers remember.

Everything Kipimo cleans up or uninstalls goes to the Trash, where Finder's **Put Back** can restore it. Only two things are permanent, emptying the Trash and removing local Time Machine snapshots, and Kipimo asks first. Kipimo takes 6.6 MB on disk and about 10 MB of memory after launch.

Kipimo is an independent project. It isn't made by MacPaw, the developer of CleanMyMac, or affiliated with MacPaw.

Kipimo is in English, Simplified Chinese, Japanese, German, French, Spanish, Brazilian Portuguese and Korean, and follows your Mac's language. You can set Kipimo's language in System Settings › General › Language & Region › Applications.

<p align="center"><sub><em>Kipimo</em> (kee-PEE-moh) is Swahili for "measurement" or "gauge".</sub></p>

## Contents

- [The panel](#the-panel)
- [Tools](#tools): [Smart Scan](#smart-scan) · [Clean up](#clean-up) · [Clutter](#clutter) · [Space](#space) · [Uninstall](#uninstall) · [Updates](#updates) · [Startup items](#startup-items) · [Maintenance](#maintenance) · [Privacy](#privacy)
- [Alerts and the weekly summary](#alerts-and-the-weekly-summary)
- [Install](#install) · [Updating Kipimo](#updating-kipimo) · [Uninstall Kipimo](#uninstall-kipimo)
- [Privacy and safety](#privacy-and-safety)
- [Resource use](#resource-use)
- [Troubleshooting](#troubleshooting)
- [Development](#development)
- [License](#license)

## The panel

Click the menu bar icon to open the panel.

<p align="center">
  <img src="docs/images/panel.png" width="320" alt="The Kipimo panel: Mac Health, Protection, a tab for each drive, Memory, Battery, CPU, Network, Devices and today's recommendation">
</p>

| Card | Shows |
|---|---|
| Mac Health | An overall status, with your Mac's model and memory, or what needs attention |
| Protection | Whether XProtect, the malware protection built into macOS, is on, and when its definitions were updated |
| Startup disk | Free space, with a **Clean up** button. With more drives connected, each has a tab, with **Scan** and an eject button |
| Memory | Memory pressure; hover for used, compressed and swap |
| Battery | Charge, charging state and the power the Mac is drawing, in watts |
| CPU | Load, chip temperature and the busiest app |
| Network | Download and upload speed |
| Devices | Battery levels of AirPods, keyboards, mice and other Bluetooth devices |
| Today's recommendation | The one thing most worth doing, if anything is: see below |

The panel refreshes every 2 seconds while it's open (every second, if you choose that in Settings). When it's closed, Kipimo checks once a minute and colours the menu bar icon if something needs attention.

Kipimo recommends something only when acting on it makes a difference. Junk and a full Trash count when space is short or when they'd free at least a tenth of your free space or 25 GB, and apps that update themselves aren't mentioned. It also points out files left by an app you deleted, new or suspicious startup items, an app that has kept the processor busy in the background for 45 minutes, a nearly full external drive, and a Time Machine backup older than 10 days. **Later** hides a suggestion until tomorrow, for a week or for good; Settings › General brings hidden ones back.

**Open Kipimo** opens the tools, starting with Smart Scan. The gear opens a menu with Settings, Launch at Login, Check for Updates and Quit.

<br clear="right">

## Tools

### Smart Scan

<p align="center">
  <img src="docs/images/tools-smart.png" width="820" alt="Smart Scan: junk to clean, extra copies of files, apps with an update, and startup items, with a tick for what it can fix">
</p>

Smart Scan runs four checks at once: junk that is safe to clean, extra copies in your folders, apps with an update, and startup items worth a look. **Fix Selected…** says what it will do and, once you confirm, cleans the junk, keeps one of each duplicate and installs the updates that don't need an app to quit. Duplicates start unticked, because they are your own files. Startup items are only pointed out.

Double-click a line to open its tool, with the details.

### Clean up

<p align="center">
  <img src="docs/images/tools-clean.png" width="820" alt="Clean up: categories of caches, logs and developer files, each with a risk label and a size">
</p>

Clean up finds files that apps and macOS recreate when they need them: app and macOS caches, logs and crash reports, Xcode build data, old device symbols and simulators, and package manager caches (Homebrew, npm, Yarn, pnpm, Cargo, pip, Gradle, CocoaPods and Go). It also lists old Xcode archives, Mail's copies of attachments you've opened, and iPhone and iPad backups older than 90 days. Backups always start unticked, because a backup may be the only copy of a device's data.

Three more categories start unticked, for you to look through:

- **Old installers**: disk images and packages in Downloads and on the Desktop, over a month old.
- **Project build folders**: `node_modules`, `target` and the like, in projects untouched for a month.
- **Leftovers of removed apps**: settings and data of apps no longer on your Mac, unused for two months.

Each category shows its size and a risk label, and expands to list every item. Items that would be slow to download again start unticked with a note saying why. These include browsers used for automated testing, AI models, and items over 1 GB. Caches that a running app is using are skipped; **Quit Open Apps…** quits those apps, so their caches can go too. To keep something for good, right-click it and choose **Never Clean This**.

**Clean** moves the ticked items to the Trash. Space comes back when the Trash is emptied: **Empty Trash…** does that, after you confirm, for the Trash of every connected drive, and reports the space it freed.

### Clutter

<p align="center">
  <img src="docs/images/tools-clutter.png" width="820" alt="Clutter: groups of similar photos, with the selected photo above the one Kipimo suggests keeping">
</p>

Clutter looks through Desktop, Documents, Downloads, Movies, Music and Pictures, or your home folder, or any folder you choose, and changes nothing until you say so. It finds:

- **Duplicates**: files that are the same byte for byte. **Tick All but One** leaves the copy that was filed somewhere rather than the one in Downloads.
- **Similar photos**: the same shot edited, exported or resized, and bursts. Select one to see it above the photo Kipimo suggests keeping.
- **Large and old**: files over 100 MB, and files over 10 MB that haven't been used for a year.

One file of each group can't be ticked, so one always stays. Before a duplicate goes to the Trash, Kipimo compares it once more with the copy that stays.

Clutter leaves out hidden files, the Library, apps, software projects and iCloud files that aren't downloaded. Copies that share their space on disk, as Finder's **Duplicate** makes them, aren't listed when removing them would free nothing.

### Space

<p align="center">
  <img src="docs/images/tools-space.png" width="820" alt="Space: a map of the System Applications folder, each app a rectangle as large as its share">
</p>

Space shows what is using your disk, folder by folder, largest first. Choose your home folder, a disk or any other folder, then open folders to go deeper. **Map** draws the same folder as rectangles, each as large as its share, and **Largest files** lists the biggest files anywhere inside. Sizing `/System/Applications` (14,351 files, 668 MB) took 0.1 seconds on an M5 Max.

**Show in Finder** reveals the selected items, and **Move to Trash…** removes them after you confirm. Command-click or Shift-click to select several. Kipimo won't move iCloud Drive's top-level folders, app containers, running apps or system folders.

### Uninstall

<p align="center">
  <img src="docs/images/tools-uninstall.png" width="820" alt="Uninstall: installed apps with their size and last use, and the files an app keeps in the Library">
</p>

Pick an app to see everything it stores on your Mac: preferences, caches, saved window state, containers and more. The list sorts by name, size or last use.

An app's preferences and caches start ticked. Its data, such as Application Support folders and containers, starts unticked, so documents and message history aren't removed by accident. If the app or any of its background helpers is running, Kipimo says so and offers to stop it. Apps that come with macOS can't be removed.

Command-click or Shift-click to uninstall several apps at once. Open ones quit first, and only the files that start ticked go with them.

**Reset App…** moves the ticked settings and data to the Trash and leaves the app where it is, so it starts afresh the next time you open it.

When you drag an app to the Trash yourself, Kipimo sends a notification about 30 seconds later listing the files the app left behind. You can review them and move the ones you choose to the Trash.

<p align="center">
  <img src="docs/images/review.png" width="620" alt="The leftovers review for an example app: caches, preferences and saved state ticked; data folders unticked">
</p>

### Updates

<p align="center">
  <img src="docs/images/tools-updates.png" width="820" alt="Updates: apps with a newer version available, where it was found, and its release date">
</p>

Updates checks each app's update feed (Sparkle, electron-updater and Visual Studio Code's) and the App Store for newer versions. Each result shows your version, the new version and its release date.

**Update** installs a new version when the app's feed offers it as a zip or disk image, and **Update All** does that for every such app. Kipimo makes the same checks as Download and Replace: the new copy's signature must be intact and from the same developer as the copy you have. An open app quits first and opens again afterwards, and the old version goes to the Trash. For other apps, the button opens the place where you update them: the App Store, the app's own updater or its download page.

Right-click an app and choose **Hide This App's Updates** if you'd rather not hear about them.

### Startup items

<p align="center">
  <img src="docs/images/tools-startup.png" width="820" alt="Startup items: launch agents and daemons from Google, Valve, Zoom and OrbStack, each with its signer; Steam's agent is selected">
</p>

Startup items lists everything set to start automatically: apps that open at login, items allowed to run in the background, and launch agents and daemons. Each entry shows who signed it, whether it's running, and the program it runs. Kipimo flags items that are unsigned, signed only for this Mac, have an invalid signature, or point at a missing file.

- **Turn Off** stops a launch agent and keeps it from starting at login; **Turn On** brings it back. Select several to switch them together.
- **Disable and Move to Trash…** stops a launch agent of yours and moves its file to the Trash. Put Back restores the file, and the item starts again at your next login.
- Login items and background items are managed in System Settings, and Kipimo opens the right page.
- Entries left by apps you deleted get **Remove Leftover Entries**. It opens Login Items in System Settings, which makes macOS remove them, and scans again.
- Kipimo needs Full Disk Access to list login items and background items. Without it, a banner offers **Open Full Disk Access…**, or **Use Password…** to read them for that scan with your administrator password.
- Items installed for all users need an administrator. **Turn Off with Password…**, **Turn On with Password…** and **Remove with Password…** run the commands shown, after macOS asks for your password, once however many you selected. **Copy Commands** gives them to you for Terminal instead.
- **Check Apps for Broken Signatures** verifies the apps in Applications and lists those whose code signature is broken.
- **Ignore** is for a flagged item, or an app from the signature check, that you already know about. It stays in the list, dimmed and marked Ignored, and stops counting toward "need a look", the menu bar icon's colour, Mac Health and Today's recommendation. An ignored app also stops counting as broken. The item counts again if its problem changes, for example a new flag, a rebuilt program, or an app that was updated or reinstalled. **Stop Ignoring** undoes it.

**Reinstall…** opens a source for a good copy of an app whose signature broke:

- its App Store page, for an App Store app;
- the download its update feed offers, for an app the Updates tool can check;
- otherwise its developer's site, if the app or its feed names it.

If Kipimo has none of these, it shows the app in Finder, and you can replace it with a new copy from its developer.

**Download and Replace…** appears when the feed offers the app as a zip or disk image. Quit the app first. Kipimo downloads it, unpacks it, and checks that the new copy's signature is intact and is a Developer ID signature from the same team as your copy. Then it moves the old copy to the Trash and puts the new copy in its place. If a step fails, nothing changes, and after a replacement, Put Back restores the old copy.

Kipimo doesn't re-sign broken apps. A new signature made on your Mac would replace the developer's, which can break the app's keychain access, its entitlements and its updates.

### Maintenance

<p align="center">
  <img src="docs/images/tools-maintenance.png" width="820" alt="Maintenance: five tasks, each saying when it helps, and the programs using the processor">
</p>

Maintenance is for when something isn't working right. None of it needs doing regularly, so each task says what it helps with:

- **Clear the DNS cache** and **Rebuild the Spotlight index**, which ask for your password;
- **Rebuild the "Open With" menu** and **Reset Quick Look previews**;
- **Remove local Time Machine snapshots**, when space stays taken after deleting files. They can't be brought back. Backups on other disks stay.

Below the tasks are the programs using the most processor time right now. **Quit…** ends the one you select, after you confirm.

### Privacy

<p align="center">
  <img src="docs/images/tools-privacy.png" width="820" alt="Privacy: caches, cookies and history of each browser profile, with their sizes">
</p>

Privacy lists the caches, cookies and history each browser keeps, by profile. Only caches start ticked: clearing cookies signs you out of websites. Bookmarks, passwords and open tabs are never touched.

It covers Safari, Chrome, Firefox, Edge, Brave, Arc, Dia, Comet, Vivaldi, Opera, Chromium, Zen, LibreWolf and Waterfox. A browser has to be closed while its data is cleared, and **Quit Open Browsers…** does that for you. Firefox and the browsers built on it keep history in one file with the bookmarks, so their history can only be cleared in the browser. Safari's data needs Full Disk Access, and only its default profile is covered.

## Alerts and the weekly summary

<p align="center">
  <img src="docs/images/settings-alerts.png" width="520" alt="Settings, Alerts tab: startup disk, Trash, Bluetooth battery, external drives and leftovers">
</p>

Kipimo can notify you when:

- the startup disk has less than 20 GB free;
- the Trash grows past 2 GB;
- a Bluetooth device's battery drops below 20%;
- an external drive is connected or ejected;
- an app you moved to the Trash left files behind.

Each alert can be switched off and its limit changed in **Settings › Alerts**. An alert fires when a value crosses its limit, and not again until the value recovers.

Once a week (Sunday at 10:00 unless you change it), Kipimo sends a notification with how much space a cleanup would free and how many app updates are waiting.

## Install

Download [Kipimo-macOS-arm64.dmg](https://github.com/piedol/kipimo/releases/latest/download/Kipimo-macOS-arm64.dmg) from the [latest release](https://github.com/piedol/kipimo/releases/latest). It needs a Mac with Apple silicon and macOS 15 or later. Open it, drag **Kipimo** onto the Applications folder in its window, and open Kipimo from Applications. Kipimo is signed and notarized by Apple.

### Build from source

You need:

- a Mac with Apple silicon and macOS 15 or later;
- the Xcode Command Line Tools (`xcode-select --install`);
- Rust 1.98 or later, from [rustup](https://rustup.rs).

```bash
git clone https://github.com/piedol/kipimo.git
```

```bash
cd kipimo && scripts/bundle.sh --install
```

The script builds Kipimo, signs it, copies it to `/Applications` and opens it. It signs with `KIPIMO_SIGN_IDENTITY` if that's set, or else with the first Developer ID Application certificate in your keychain. Without either, it uses an ad-hoc signature, which works on your Mac, but macOS then forgets Kipimo's Full Disk Access after every rebuild.

### First launch

When Kipimo first opens:

1. Allow notifications when macOS asks. Alerts, the weekly summary and new versions of Kipimo use them.
2. If Settings › General says Kipimo can't read the Trash, click **Open Full Disk Access…** and turn Kipimo on. It needs this to measure the Trash, to notice apps you drag there, to list login and background items, to read Safari's data, and to look for duplicates without macOS asking about each folder.
3. To start Kipimo when you log in, turn on **Launch Kipimo at login** in Settings › General.

Kipimo has no Dock icon. To quit, open the panel and choose **Quit Kipimo** from the gear menu.

### Updating Kipimo

Choose **Check for Updates…** from the gear menu, or from the menu you get by right-clicking the menu bar icon, to look for a new version. Kipimo also checks about a minute after it starts if the last check was more than a day ago, then daily while it runs. To stop these checks, turn off **Check for updates automatically** in Settings › General.

When a new version is out, a notification says so and the menu shows **Update to Kipimo X.Y.Z…**. Choose it, or click the notification, to read the release notes, then click **Install and Relaunch**.

Kipimo downloads the release from GitHub and installs it only if the download matches the checksum GitHub lists for it and the app inside is signed by Kipimo's developer and notarized by Apple. The old copy goes to the Trash and the new version opens in its place. If the Kipimo window is moving files to the Trash, downloading an app or asking you to confirm something, the install waits until that's finished, then closes the window. If your account can't make changes in the folder Kipimo is in, Kipimo opens the release page in your browser instead.

### Uninstall Kipimo

1. Turn off **Launch Kipimo at login** in Settings › General, then quit Kipimo from the gear menu.
2. Move `/Applications/Kipimo.app` to the Trash.
3. Move `~/Library/Caches/top.piedol.kipimo` to the Trash, along with `~/Library/Caches/Kipimo` if updates left it there, and run `defaults delete top.piedol.kipimo` to remove its settings.
4. Remove Kipimo from System Settings › Privacy & Security › Full Disk Access, if you added it.

## Privacy and safety

- Kipimo moves files to the Trash. It deletes for good only what's in the Trash, when you click **Empty Trash…**, and local Time Machine snapshots, when you run that task in Maintenance. It asks before both.
- It acts only on the items you tick, and asks before it moves anything. Cancel is the default button in every confirmation, so pressing Return never removes files.
- It never changes the contents of an app bundle or re-signs an app. Updating or replacing an app swaps the whole app for its developer's copy, after checking that copy's signature.
- It runs as your user, without a privileged helper. Administrator rights come into play only for actions that say so, such as **Turn Off with Password…**, and macOS asks for the password itself.
- It goes online only to check for updates and, when you ask, to download an app's update, a replacement app or a new version of Kipimo.
- Kipimo checks GitHub once a day for a new version. You can turn this off in Settings › General.
- Smart Scan and the Updates tool check your apps at most once a day, when you click **Check Now**, and when you click **Reinstall…** for an app whose feed it hasn't checked in the last day. Each update feed is asked only about its own app. **Update**, **Download and Replace…** and Smart Scan's **Fix Selected…** download the app from the link in its feed, and only when you click them. App Store apps are looked up through Apple's public lookup service in batches of up to 40, so Apple sees which App Store apps you have. Kipimo sends no analytics.

## Resource use

Measured on a MacBook Pro with an M5 Max:

| Measure | Value |
|---|---|
| App size | 6.6 MB |
| Memory after launch | about 10 MB |
| Memory once its windows have been opened | about 30 MB |
| CPU, panel closed | about 0.04% |

The tools run in a separate process that quits when their window closes, so the memory they need is given back.

## Troubleshooting

| Problem | Fix |
|---|---|
| The panel says Kipimo can't read the Trash | Click **Open Full Disk Access…** in Settings › General and turn Kipimo on. |
| Startup items lists entries from apps you deleted | Click **Remove Leftover Entries**. macOS removes them when Login Items opens in System Settings. Entries it keeps can't start, since their apps are gone. Ignore them to stop the warning. |
| Startup items says login and background items need Full Disk Access | Click **Open Full Disk Access…** in the banner, turn Kipimo on and click **Scan Again**. **Use Password…** reads them for that scan instead. |
| Uninstall says macOS blocked the move | Allow Kipimo in System Settings › Privacy & Security › App Management. Kipimo offers to open that page. |
| No notifications arrive | Check System Settings › Notifications › Kipimo, then click **Send a Test Notification** in Settings › Alerts. |
| You removed something you need | Open the Trash in Finder, select the item and choose **Put Back**. |
| Battery watts or CPU temperature are missing | macOS didn't report them on this Mac. The rest of the panel keeps working. |
| An update opens the release page instead of installing | Your account can't make changes in the folder Kipimo is in. Download the disk image from that page and drag **Kipimo** onto Applications. |

## Development

```text
crates/
├── app        the AppKit interface (objc2): panel, tools window, Settings, notifications
├── core       the home folder, reading and sizing folders, and moving things to the Trash
├── sys        readers: CPU, memory, disk, network, battery and power, temperature, Bluetooth, XProtect
├── clean      Clean up, Uninstall, the leftover finder and browser data
├── space      folder sizes for Space, duplicates and look-alike photos for Clutter
├── startup    startup items, code signatures and the broken-signature check
└── updates    update feeds and App Store versions
```

The engine crates (`clean`, `space`, `startup` and `updates`) have no UI code, and each documents its API at the top of its `lib.rs`. Tests run against synthetic folders in a temporary directory and never touch your home folder.

Power and temperature come from private IOKit interfaces (IOReport and the SMC), so those two readings may stop working in a future version of macOS.

`crates/app/src/update/` checks GitHub for a new release of Kipimo and installs it: the download, the checksum, signature and notarization checks, and replacing the app and reopening it. The folder is shared with piedol's other Mac apps and kept the same in each. Kipimo's menu item, setting, notification and update window are in `crates/app/src/update_ui.rs`.

To test an update with a copy in another folder, next to the installed Kipimo:

```bash
TMPDIR=/tmp/kipimo-update KIPIMO_UPDATE_TEST=install KIPIMO_LOG=1 /path/to/Kipimo.app/Contents/MacOS/Kipimo
```

It opens the tools window, checks GitHub and installs a newer release without asking, closing the tools window first. The separate `TMPDIR` keeps it from finding the installed Kipimo's lock file and quitting. `KIPIMO_UPDATE_FEED=<url>` reads the release from that URL instead of GitHub.

For a release, `scripts/bundle.sh --notarize` notarizes Kipimo, zips it as `dist/Kipimo-macOS-arm64.zip`, which installed copies update from, and makes `dist/Kipimo-macOS-arm64.dmg` for new installs. The disk image opens to a window with Kipimo, an arrow and the Applications folder, and needs [dmgbuild](https://github.com/dmgbuild/dmgbuild), installed once with `python3 -m venv ~/.local/share/dmgbuild-venv && ~/.local/share/dmgbuild-venv/bin/pip install dmgbuild`. `scripts/make-dmg.sh` and its two helper scripts are shared with piedol's other Mac apps and kept the same in each.

### Translations

Kipimo is translated into Simplified Chinese, Japanese, German, French, Spanish, Brazilian Portuguese and Korean. It uses the language macOS picks for it: your preferred languages in System Settings › General › Language & Region, or the one set for Kipimo there.

Text the user sees goes through the calls in `crates/app/src/i18n.rs`, with the English text as the key:

```rust
tr("Quit Kipimo")                                // fixed text
trf("Saved to {folder}", &[("folder", &name)])  // values in the text, by name
trn(count, "{n} item", "{n} items")          // counts; both forms are literal
```

- Keys must be string literals, so the test below can find them. Translate whole sentences: `trf("Saved to {folder}", …)`, never `tr("Saved to") + &name`, because word order differs between languages.
- Placeholders are named, `{folder}` rather than `{}`, so a translation can move them.
- The engine crates (`clean`, `space`, `startup`, `updates`) have no UI code, so text they produce is translated in the app crate, with a `tr("…")` literal for each value. Leave untranslated: product and brand names, file names, URL schemes, settings keys, log and debug output, and the self-tests.
- Each language is a flat JSON object in `locales/<lang>.json`, from the English text to the translation. `scripts/bundle.sh` turns each into `<lang>.lproj/Localizable.strings` in the app bundle.

`cargo test` runs `catalogs_match_the_source`, which fails when a catalog is missing a key, still has a key the code no longer uses, or has different placeholders from the English. Add the new English text to every catalog when you add a string.

To see the app in a language without changing your Mac's settings:

```bash
open /Applications/Kipimo.app --args -AppleLanguages '(de)'
```

### Contributing

Bug reports and pull requests are welcome. Before opening a pull request, run:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Credits

Kipimo calls Apple's frameworks through [objc2](https://github.com/madsmtm/objc2). It uses [ureq](https://github.com/algesten/ureq) with [rustls](https://github.com/rustls/rustls) for the Updates tool's checks, and [plist](https://github.com/ebarnard/rust-plist) and [quick-xml](https://github.com/tafia/quick-xml) to read app metadata and update feeds.

## License

Copyright 2026 piedol.

Kipimo is free software under the [GNU General Public License v3.0 or later](LICENSE). You can use, study, share and change it, including at work. If you distribute a modified version, you must release its source under the same license.
