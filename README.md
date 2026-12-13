# Hitchhiker

A native desktop YouTube client in Rust with the 2013-2014 "Hitchhiker" look:
white masthead over a grey page, text guide down the left with a red selected
row, content in white cards, red Subscribe button. No webview; everything is
drawn with [iced].

Unofficial. Not affiliated with YouTube or Google.

## Status

Works today:

- Home page with shelves of videos (thumbnail, title, channel, views, age)
- Search from the masthead with suggestions as you type (arrow keys pick one),
  a Filters panel (upload date, type, duration, sort by views), matching
  channels above the videos, and more results as you scroll
- Watch page: player, title, channel row with subscriber count, view and like
  counts, upload date, description, comments with their replies, "Up Next"
  related videos that keep loading as you scroll
- Channel pages (click a channel's name on a watch page or in results): the
  channel art, and Videos, Playlists and About tabs (description, links,
  joined date, view count)
- Playlist pages: the numbered list of a playlist's videos. "Play all" plays
  them in order with the queue beside the player; playlists also appear in
  search results
- Autoplay: when a video ends, the first "Up Next" video plays (switch it in
  the Up Next heading or in Settings)
- Playback from 144p to 2160p with seeking, volume and mute; the quality
  button in the control bar opens a menu of the resolutions (starts at 720p).
  Clicking the picture pauses and resumes; a double click goes fullscreen.
  A seek shows the nearest keyframe at once (about 0.2 s at 2160p60), then
  the exact frame; a new seek cuts short a segment download in progress.
  Playback speed from 0.25x to 2x without changing pitch; hovering the seek
  bar shows a preview frame; the volume is kept between runs
- Resume where you left off: each video picks up where it was stopped, and
  thumbnails of videos you have watched carry a red bar showing how far
- Back and forward (Alt + arrow keys, the mouse's side buttons, or the
  keyboard's browser keys), returning to where each page was scrolled
- Subtitles in any language the video has (the CC button's menu), fullscreen,
  live streams with their live chat
- Signing in with a Google account (see below): your home feed, Subscriptions,
  Watch History, subscribing to channels, liking and disliking videos, and the
  account's name and picture in the masthead. The watch page shows whether
  you already like the video and subscribe to its channel
- Light and dark colour schemes (the sun/moon button in the masthead)
- Two looks, switched in Settings (the side bar's last item): Hitchhiker's
  2013-2014 layout, or a flat modern one in the manner of FreeTube (a fixed
  side bar with icons that the menu button narrows, back and forward arrows,
  rounded cards, larger grid thumbnails, red accents)
- Optional third-party services, each off until ticked in Settings:
  Return YouTube Dislike (dislike counts and the red/green sparkbar),
  SponsorBlock (skips the chosen segment categories, marks them on the seek
  bar and says what it skipped) and DeArrow (crowd-sourced titles in place of
  clickbait ones on the watch page). SponsorBlock and DeArrow are asked by a
  four-digit hash prefix of the video id, never the id itself; all three go
  through their own HTTP client, without YouTube's cookies
- A Recommended page: an endless grid of videos that keeps loading as you
  scroll (your account's recommendations first when signed in, then searches
  on dozens of topics mixed together), with no length limit
- Quick starts: YouTube is contacted while the window is still opening, a
  video's streams are fetched ahead once the pointer rests on its thumbnail,
  and the watch page takes the channel's picture and subscriber count from
  the page itself. From launch, `--watch` shows the first picture after
  about 1.2 s here, 4K included (it was about 2 s)
- An interface scale fitted to the screen, adjustable with Ctrl `+` / `-` / `0`
- The original-language audio on videos YouTube has dubbed (automatic dubs
  included), whichever language the dubs are in

### Signing in

"Sign in" shows a short code and asks you to enter it at
`google.com/device`, the way a television does. You type your password into
Google's page only; the application never sees it and receives tokens from
Google once you approve. Google lists the access as "YouTube on TV"; it can be
withdrawn there (Google Account, Security, third-party access) or with "Sign
out" here.

The tokens are kept in `account.json` in the settings folder
(`%APPDATA%\hitchhiker\` on Windows, `~/.config/hitchhiker/` elsewhere),
readable by your user only. Anyone who can read that file can act as your YouTube account, so
treat it like a saved password.

Keys on the watch page: `Space` or `k` play/pause, `←` / `→` seek 5 seconds,
`j` / `l` 10 seconds, `0` to `9` jump to that tenth of the video, `Home` /
`End` to either end, `↑` / `↓` volume, `<` / `>` speed, `m` mute, `c`
subtitles, `f` or `F11` fullscreen, `Esc` leaves fullscreen. Everywhere:
`Alt` + `←` / `→` back and forward, `Ctrl` + `+` / `-` / `0` interface scale. In fullscreen the control bar hides after three seconds
without mouse movement; the keyboard does not bring it back.

## Build

Requirements:

- Rust 1.88 or newer
- FFmpeg 9.x development files (shared libraries) and libclang, on Windows
  and Linux alike; 7.1 is the oldest that builds
- ALSA development files on Linux (sound output)

On Linux, use the distribution's FFmpeg packages only where they are 9.x;
Ubuntu 24.04, for one, ships 6.1, which does not build. Otherwise unpack a
shared FFmpeg 9.x build with development files (a `linux64-gpl-shared`
build from BtbN/FFmpeg-Builds, or your own with `--enable-shared
--enable-vaapi`) and point pkg-config and the loader at it:

```sh
# Debian / Ubuntu: everything but FFmpeg
sudo apt install pkg-config libclang-dev libasound2-dev libva-dev
export PKG_CONFIG_PATH=$HOME/ffmpeg9/lib/pkgconfig
export LD_LIBRARY_PATH=$HOME/ffmpeg9/lib
```

The oxivideo fork is expected in `vendor/oxivideo` (branch `player` of the
fork of <https://github.com/AdrianEddy/oxivideo>); see
`crates/player/README.md` for what it changes.

```sh
cargo run --release                       # home page
cargo run --release -- --search "blender open movie"
cargo run --release -- --watch aqz-KE-bpKQ
cargo run --release -- --help
```

Build with `--release`. The binary is `target/release/hitchhiker`, about
28 MB. A plain `cargo build` makes a debug binary of around 800 MB: nearly
all of that is debug information for the 500 crates underneath, and it also
runs slower.

### Windows

Built and played on Windows 11 (NVIDIA RTX 4050 laptop, FFmpeg 9.1 from
gyan.dev in `C:\ffmpeg`), zero-copy display included.

1. Rust with the MSVC toolchain (<https://rustup.rs>), and Visual Studio
   Build Tools with "Desktop development with C++".
2. LLVM, which generates the FFmpeg bindings:
   `winget install LLVM.LLVM`, then set `LIBCLANG_PATH` to its `bin` folder
   (usually `C:\Program Files\LLVM\bin`).
3. A **shared** FFmpeg 9.x build with development files (`include`, `lib`,
   `bin`), for example the "full-shared" release build from gyan.dev or a
   `win64-gpl-shared` build from BtbN/FFmpeg-Builds. Unpack it, set
   `FFMPEG_DIR` to that folder, and add its `bin` folder to `PATH` so the
   DLLs are found when the program runs.
4. Build and run from a new terminal (so the variables are picked up):

```bat
cargo build --release
set HH_LOG=info
target\release\hitchhiker.exe --watch aqz-KE-bpKQ
```

Settings, watch progress (`progress.conf`) and the saved sign-in go to
`%APPDATA%\hitchhiker\`. The C runtime is linked in (`.cargo/config.toml`),
so the executable needs no Visual C++ Redistributable.

#### Packaging

```powershell
powershell -ExecutionPolicy Bypass -File packaging\windows\package.ps1
```

builds the release binary and writes to `dist\`:

- `Hitchhiker\`: a portable folder (`hitchhiker.exe`, the five FFmpeg DLLs it
  links, FFmpeg's licence); runs on a machine without FFmpeg installed
- `Hitchhiker-<version>-windows-x64.zip`: the same folder, zipped
- `Hitchhiker-<version>-setup.exe`: an installer, when NSIS (`makensis`) is
  on `PATH` or in Program Files. It installs for the current user under
  `%LOCALAPPDATA%\Programs\Hitchhiker` (no administrator rights), adds a
  Start menu entry and an entry in Settings > Apps for uninstalling. Settings
  and the sign-in are left in place on uninstall.

`-FFmpeg <folder>` picks the FFmpeg build to bundle (default `FFMPEG_DIR`,
else `C:\ffmpeg`); `-SkipBuild` packs the existing binary. The icon is drawn
by `packaging/make_icon.py` into `assets/`.

FFmpeg "full" and "gpl" builds are GPL-licensed. Bundling one makes the
package subject to the GPL's terms for redistribution (offering the
corresponding source among them); an LGPL build of FFmpeg avoids that if you
plan to hand the package to others.

The log should say `showing WxH frames on a layer of their own` a moment
after a video starts: the picture is then handed to the system compositor
and the window is not redrawn for every frame (see `crates/player/README.md`,
"The video layer"). With `set HH_LAYER=off` it says `showing WxH frames
without copying them through system memory` instead: NVIDIA cards share
frames through CUDA, others (Intel, AMD) through Direct3D 11 textures.

On Linux under Wayland the same layer exists for VA-API decoding (Intel,
AMD), as a subsurface beneath the window, but it is not on by default: it
has not yet been run on a real Wayland session. `HH_LAYER=1` turns it on.

### Optional: the GStreamer backend

A second player backend built on iced_video_player is kept in the tree but
not built by default. It plays 360p and one adaptive stream that cannot seek,
and exists as a fallback and as a second implementation of the player trait.

```sh
sudo apt install libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
  gstreamer1.0-plugins-bad gstreamer1.0-libav
cargo run --release --features gstreamer             # both backends built in
HH_PLAYER=gstreamer cargo run --release --features gstreamer   # and this one used
cargo run --release -p hh-app --no-default-features  # interface only, no player
```

Set `HH_LOG=info` (or `debug`) for logs on stderr; `info` reports how long a
video took to start, `debug` adds shown and dropped frame counts every five
seconds. Preferences (colour scheme,
interface scale) are kept in `~/.config/hitchhiker/settings.conf`.

## Layout

```
crates/
  app/      binary `hitchhiker`: routing, state, page composition
  ui/       Hitchhiker theme and widgets (masthead, guide, lockups, watch, controls)
  api/      the only crate that touches innertube-rs; plain data types out
  player/   VideoBackend trait + backends; see crates/player/README.md
```

Dependencies point one way: `app` uses the other three, which do not know
about each other. `ui` takes borrowed data and messages, so it has no idea
where videos come from; `player` has no idea what YouTube is.

| Dependency | Pinned to |
|---|---|
| iced | 0.14 (the version iced_video_player 0.6 is built against) |
| iced_video_player | git `a822ce0` (0.6.0) |
| oxivideo (`gpu-video`) | our fork in `vendor/oxivideo`, based on `e45ca79` |
| ffmpeg-next | git `8af83e5` (8.1.0), pinned by the fork |
| cpal | 0.17 |
| ash | 0.38, the version wgpu 27 uses (handles pass between the two) |
| innertube-rs | git `8c212db` (0.12.0) |
| wgpu-hal | 27.0.4 with one patch, in `vendor/wgpu-hal` (see `Cargo.toml`) |
| iced_wgpu | 0.14.0 with one addition, in `vendor/iced_wgpu`: the window as a DirectComposition visual |

## Checks

```sh
cargo clippy --workspace --all-targets
cargo fmt -p hh-app -p hh-ui -p hh-api -p hh-player   # not --all: that reformats the fork
cargo test --workspace
cargo run -p hh-api --example streams -- <video id>   # what YouTube offers for a video
cargo run -p hh-api --example search -- --long blender  # search with a filter
cargo run -p hh-api --example channel_probe -- <channel id>  # tabs of a channel
cargo test -p hh-api -- --ignored --nocapture   # talks to YouTube
cargo run -p hh-player --example play_url       # player only
```

## Known limitations

- **InnerTube is a private API.** It can change or start refusing anonymous
  clients at any time. All of that risk is in `crates/api`; the usual fix is
  bumping the pinned innertube-rs commit.
- **Stream URLs are sometimes refused.** YouTube intermittently answers 403
  for the plain media files, at times only past their first megabyte. The
  client probes each kind deep into the file and offers only what answered;
  HLS has held up throughout and is what HD normally plays from.
- **Hardware decoding.** Video is decoded on the GPU where FFmpeg has a
  decoder for it; `HH_HWDEC=off` forces software decoding. With an NVIDIA
  GPU and a Vulkan renderer (Linux and Windows) the
  decoded frames also stay on the GPU
  all the way to the screen (about half the CPU of the copying path at
  2160p60; 2160p60 VP9 plays at about a fifth of one CPU core with no late
  frames); `HH_ZEROCOPY=off` turns that off. On Linux, VA-API (Intel, AMD)
  has the same kind of path: the decoder's video processor copies each
  frame into a dma-buf the renderer shares. That path is built but has not
  yet been run on real Intel or AMD hardware; any failure falls back to
  copying. Other GPUs decode in hardware but copy each frame through system
  memory. HDR streams are not offered.
- **Renderer.** On Windows the interface draws with Direct3D 12 into a
  DirectComposition visual, so the video can be a layer of its own beneath
  it: playing a 1080p60 video keeps the graphics card's 3D engine about 7%
  busy instead of 17% (83% drawing on an NVIDIA laptop card). Where that
  cannot be set up, or with `HH_LAYER=off`, it draws with Vulkan when its
  loader is installed (also probing Direct3D 12 and OpenGL costs about 0.4 s
  at start); `WGPU_BACKEND=dx12` (or `gl`, or a list) overrides that.
- **Accounts.** Whether you subscribe to a channel is known on watch pages
  only; elsewhere the button starts as "Subscribe". Saving to playlists is
  not there.
  YouTube accepts the TV sign-in only from its TV client, so the account's
  home, Subscriptions, History, ratings and subscribing go through TV pages
  (`crates/api/src/tv.rs`); Shorts on them are left out. Everything else is
  fetched anonymously, signed in or not.
- **Comments** show the first page of a comment's replies only. **Live
  chat** is read-only and not available for replays. Search results do not
  flag live streams. The player menus close with their button, `Esc`, or a
  click on the picture.
- **Upload date, like count, reply threads and further related videos** are
  read from YouTube's raw page data, which innertube-rs does not model. That
  data is rearranged from time to time; when it is, these go missing (the
  rest of the page does not) until `crates/api/src/extras.rs` is adjusted.
- **Interface scale.** The first launch on a screen opens at 1x and rescales
  a moment later; on Wayland the window may not grow with it until it is
  next resized. Later launches open at the right size.
- **No real home feed signed out.** YouTube returns an empty home feed and an
  empty Trending page without watch history, so the home page shows topic
  searches (Music, Gaming, Sports, News, and more as it is scrolled). Signed
  in, the account's recommendations run out after a few dozen shelves and the
  topic shelves carry on from there.
- **Look.** Icons and the logo are stand-ins drawn for this project; YouTube's
  logo and sprite sheet are not redistributed. Video titles, bylines and view
  counts end in "…" where they are cut (laid out with the same shaper iced
  draws with); other text wraps. The Share / Add to tabs and Upload are
  labels only.
- **Playlists.** Mixes (YouTube's generated `RD…` playlists) are left out
  of search results; their pages do not open anonymously.
- **Watch progress** is kept on this computer only; YouTube's own watch
  history (signed in) is not read for it.

Out of scope for now, marked `TODO(...)` in the code: downloads, uploads,
saving to playlists, the Share tab.

## Next steps

1. Run the VA-API zero-copy path (8-bit and 10-bit) on real Intel and AMD
   Linux machines.
2. Saving videos to the account's playlists, and the Share tab.
3. Subscribed state on channel pages, not just watch pages.

## Credits

- Layout and colours studied from [Rehike]'s Hitchhiker templates and the
  stylesheets they reference, plus period screenshots.
- Button and guide shading checked against the classic styles in
  [StarTube] (MIT).
- Roboto (Apache-2.0) is bundled in `crates/ui/assets/fonts`.

[iced]: https://iced.rs
[Rehike]: https://github.com/RehikeRevived/Rehike
[StarTube]: https://github.com/lightbeam24/StarTube
[gst-install]: https://github.com/sdroege/gstreamer-rs#installation
