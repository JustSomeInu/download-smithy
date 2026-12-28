# Download Smithy

**Paste a video link, pick a quality, download.** For macOS, Windows and Linux, in English and German.

English · [Deutsch](README.de.md)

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

## Settings explained

**Simple** has what most downloads need. **Advanced** adds the rest; none of it has to be touched, and it has
no effect while the app is in Simple. Choices are remembered.

### Source and quality

| Setting | What it means |
| --- | --- |
| Offer copied links | When you return to the window with a video link on the clipboard, one click takes it over. Off at first. The clipboard is not stored. |
| Download a clip | Saves only a chapter or the time between **Start** and **End**. Shown for single videos. |
| Exact cuts | A clip normally starts up to a few seconds early, where the video can be cut without re-encoding. This cuts at the exact time and takes longer. |
| Quality | **Best** takes the highest resolution the site has. **1080p**, **720p** and **480p** are upper limits and give smaller files. **Audio Only** saves just the sound, **Music** saves songs sorted by artist and album. |
| Video codec | The format of the picture. **Automatic** takes the site's best version. **H.264** plays everywhere, **H.265** and **VP9** are smaller, **AV1** is the smallest and needs a new device. |
| Audio format | For Audio Only and Music. **MP3** plays everywhere, **M4A** and **Opus** sound better at the same size, **FLAC** is large, **Original** is not converted. |
| Output folder | Where files go. Click the path to change it. |
| One folder per channel | Sorts downloads into a folder named after the channel. |
| Browser cookies | Uses the sign-in of the chosen browser, for private, members-only or age-restricted videos. **None** at first. On Windows, close that browser first. |

### Advanced

| Setting | What it means |
| --- | --- |
| Container | The type of the video file. **mp4** (at first) plays nearly everywhere, **mkv** can hold everything, **webm** is meant for websites. |
| Sound in videos | The audio format inside videos. **Automatic** keeps what the site has. |
| Format ID | Picks one exact version from the list the site offers, instead of the quality above. |
| Embed metadata, thumbnail, chapters, subtitles | Puts title and channel, the preview picture, chapter marks or subtitles into the file. All off at first. |
| Subtitle languages | Language codes with commas, such as `en.*,de`. |
| SponsorBlock | Cuts out parts of YouTube videos that other viewers have marked: **Sponsor**, **Self-promo**, **Intro**, **Outro**, or **Interaction** (calls to subscribe). |
| Scope | What to do with a video link that belongs to a playlist: only the **single video**, or the whole **playlist**. |
| Playlist items | Which entries to load, such as `1-5,8`. Empty means all. |
| File names, Output template | How files are named: a ready-made pattern, or your own in yt-dlp's notation. |
| Browser profile, cookies.txt file | For a browser with several profiles, or cookies saved to a file. |
| YouTube player client | Leave it on **Auto** unless YouTube downloads stop working. |
| Speed limit | For example `2M` for 2 MB per second. Empty means no limit. Clips are not slowed down. |
| Proxy | Sends downloads through another server, such as `http://host:8080`. |
| Extra CLI flags | Further yt-dlp options for people who know them. Options that would start other programs are blocked. |
| Command | Shows the exact yt-dlp command that will run. |

### Queue

| Setting | What it means |
| --- | --- |
| Night downloads | Downloads start only between two times, such as 01:00 and 06:00. The app has to stay open and the computer awake. **Start now** makes an exception. |
| When finished (Advanced) | Play a sound, open the folder, or put the computer to sleep. |

### Following

| Setting | What it means |
| --- | --- |
| Quality, Video codec, Folder | Each followed account has its own. |
| Download new videos automatically | Without it, new videos are only listed and you choose. |
| Rules: only certain videos | Under **Edit**: words the title must or must not contain, a shortest and longest length, and **Skip Shorts**. |
| Storage limit | Under **Edit**, in GB. When a new video of the account is finished, its oldest ones go to the trash until the rest fits. Off at first. The newest always stays, and videos downloaded by hand in the Download tab are never touched. |
| Check when the app starts | Looks for new videos at each start. Off at first; **Check all** does it at any time. |
| Back up, Restore | Saves the followed accounts to a file and adds them again. |

**Tell me about new versions**, at the bottom of the window, is on at first.

## Privacy

The app only talks to the sites of your links, and to GitHub when yt-dlp is updated. With SponsorBlock on, its server is asked too. Once per start the app asks GitHub whether there is a newer version. This can be turned off, and nothing is installed by itself. Settings, history and followed accounts stay on the computer. If something goes wrong, **Copy report** puts a short text on the clipboard without file names or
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

A finished video has a "Send to" button when Cut, Shrink or Audio Smithy is installed and has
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
the workflow only builds and tests; it keeps nothing.

## License

Copyright © 2026 JustSomeInu. Free software under the [GNU General Public License](LICENSE), version 3 or
later. It comes without any warranty.

## Third-party parts

Included in the downloads: [yt-dlp](https://github.com/yt-dlp/yt-dlp) (Unlicense; its ready-made programs contain parts under other licenses), [ffmpeg](https://ffmpeg.org/legal.html) (GPL build) and [deno](https://github.com/denoland/deno) (MIT). This is not an official yt-dlp project.
