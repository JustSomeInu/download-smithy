# Download Smithy

**Paste a video link, pick a quality, download.** For macOS, Windows and Linux, in English and German.

![Download Smithy](assets/screenshot.webp)

## What it does

- Works with the sites [yt-dlp](https://github.com/yt-dlp/yt-dlp) supports. yt-dlp, ffmpeg and deno come with the app.
- Videos up to the best quality, or only the sound, with the codec of your choice.
- Music with cover and details, sorted by artist and album.
- Several links at once, playlists, or only a part of a video.
- Follows accounts and lists or downloads their new videos, all or only those that match your rules.
- One folder per channel, downloads only at night, and a searchable history.
- Speaks English and German.

## Download

Take the file for your system from the [latest release](https://github.com/JustSomeInu/download-smithy/releases/latest). Everything the app needs is included.

| System | File |
| --- | --- |
| macOS (Apple chip) | `Download-Smithy_<version>_aarch64.dmg` |
| Windows (64-bit) | `Download-Smithy_<version>_x64-setup.exe` |
| Linux (64-bit) | `Download-Smithy_<version>_amd64.AppImage` |

[Smithy Hub](https://github.com/JustSomeInu/smithy-hub/releases/latest) installs and updates all Smithy apps in one place.

To check a download, put `SHA256SUMS.txt` from the same page next to it and run
`sha256sum -c --ignore-missing SHA256SUMS.txt` (macOS: `shasum -a 256 -c --ignore-missing SHA256SUMS.txt`).
On Windows, compare the result of `Get-FileHash <file>` in PowerShell with the list.

### First start

The apps are not signed with a paid certificate, so macOS and Windows warn once.

- **macOS:** open the app and close the warning. Then go to **System Settings → Privacy & Security**,
  scroll down to the note about Download Smithy and choose **Open Anyway**.
- **Windows:** when SmartScreen appears, choose **More info**, then **Run anyway**.
- **Linux:** make the `.AppImage` executable (file properties, or `chmod +x`) and start it.

### Updating

Install the new version over the old one: run the new `-setup.exe`, replace the app in
Applications, or swap the `.AppImage`. Settings are kept.

## How to use it

1. Paste one or more links. A preview shows what they are.
2. Pick a quality, or **Audio Only**.
3. Click the output folder to change it. Tick **One folder per channel** to have downloads sorted.
4. Press **Add to queue**.

If a site asks for a login or an age check, choose the browser you are signed in with under **Browser
cookies**. If downloads stop working, press **Update** at the top right: sites change often, and a
newer yt-dlp usually helps.

Please only download what you are allowed to.

## Privacy

The app only talks to the sites of your links, and to GitHub when yt-dlp is updated. Once per start the app asks GitHub whether there is a newer version. This can be turned off, and nothing is installed by itself. Settings, history and followed accounts stay on the computer. If something goes wrong, **Copy report** puts a short text on the clipboard without file names or
folders. Nothing is sent by itself.

## Good to know

### Language

English or German, by the system's language. The choice is at the top right.

### Video codec

Under Quality, "Video codec" sets what the finished file contains: H.264, H.265, VP9 or AV1.
If the site offers the video in that codec at the best resolution your quality allows, it is
downloaded as it is. If not, it is converted afterwards, which takes longer; the resolution
stays the same. Should converting fail, the downloaded file is kept. With Audio Only the list
offers audio formats instead. The codec of the sound in videos is in Advanced.

### Music

**Music** saves the sound as `Artist/Album/01 - Title`, with a square cover, title, artist, album, track
number and year in the file. The link of an album or playlist saves all of its songs. What the site does
not say is taken from a title such as "Artist - Title", the channel and the name of the playlist. Single
songs without an album are in the artist's folder.

### One folder per channel

The checkbox below the output folder sorts downloads into a folder named after the channel, or
the uploader on sites without channels. Videos without either go into "Other". Followed accounts
have the same choice of their own. Files that are already there are not moved.

### Links from outside

Start the app with links or with text files of links, for example `ytdlp-gui list.txt`: they
are put into the link field, and nothing downloads until you add them to the queue. Lines
starting with `#` are left out. If the app is already running, its window takes them over.

### Followed accounts

Following an account lists its new videos, or downloads them by itself. "Back up" saves the
followed accounts and what has been seen to one file, "Restore" adds them again, here or on
another computer. Folders, cookies, proxy, speed limit and extra flags are not in the file;
restored accounts take those from the Download tab.

### When finished

In Advanced, below the queue: play a sound, show the last file in its folder, or put the
computer to sleep once every download is done. All are off by default. Sleep waits 30 seconds
with a large Cancel button. It does not happen if a download failed or was cancelled, while
some still wait for the night, or if something new was started.

A finished video has a "Send to" button when Cut Smithy or Shrink Smithy is installed and has
been opened once, audio when Audio Smithy is.

### When a site stops working

Sites change, and yt-dlp then needs an update. The app recognizes such errors and offers
**Update & retry**. If yt-dlp is already the newest, it offers the nightly version, which gets
fixes sooner. The full error is still in the log.

If a download fails, "Copy report" copies versions, system, link, error and log, without
your home folder, passwords or most link parameters. Nothing is sent.

## For developers

### Building

See `build_macos.sh`, or run `scripts/fetch_binaries.sh` and then `cargo tauri build`.

### Releases

Set the version in `src-tauri/tauri.conf.json` and `src-tauri/Cargo.toml`, commit, and push the tag `v<version>`.
`.github/workflows/build-releases.yml` stops if the two do not match. It builds the three files into a draft,
adds `SHA256SUMS.txt` and publishes the release once every build has succeeded. Started by hand,
the workflow only builds and keeps the files for a few days, without a release.

## License

Copyright © 2026 JustSomeInu. Free software under the [GNU General Public License](LICENSE), version 3 or
later. It comes without any warranty.

## Third-party parts

Included in the downloads: [yt-dlp](https://github.com/yt-dlp/yt-dlp) (Unlicense; its ready-made programs contain parts under other licenses), [ffmpeg](https://ffmpeg.org/legal.html) (GPL build) and [deno](https://github.com/denoland/deno) (MIT). This is not an official yt-dlp project.
