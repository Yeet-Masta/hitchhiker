# hh-player

Backend-agnostic video playback for iced. The application only ever sees
`Box<dyn VideoBackend>`; which decoder is behind it is decided in one function,
`default_backend()`.

| Backend | File | Status |
|---|---|---|
| `IcedVideoPlayerBackend` | `src/backend/ivp.rs` | implemented: [iced_video_player] 0.6 (GStreamer `playbin`) |
| `OxiVideoBackend` | `src/backend/oxi/` | implemented: FFmpeg through our oxivideo fork, cpal for sound; the default |
| `NullBackend` | `src/backend/null.rs` | fallback when built without a backend; also a test double |

No `iced_video_player`, `gstreamer` or `url` type appears outside
`src/backend/ivp.rs`.

## Try it

```sh
cargo run -p hh-player --example play_url                # sample clip
cargo run -p hh-player --example play_url -- <url>       # file:// or https://
```

## Design decisions

**Object-safe trait, not generics.** `Box<dyn VideoBackend>` keeps the backend
choice out of every type signature in `app`, and lets a build (or a runtime
setting, later) swap implementations without recompiling callers. The cost is
one virtual call per control action, which is nothing next to decoding video.

**Pull-based: `tick()` instead of callbacks.** Backends never call into the
application. The app calls `tick()` on a timer (`TICK_INTERVAL`, 100 ms) and
gets back a `Vec<PlayerEvent>`. This fits iced's `update` loop, needs no shared
mutable state between a decoder thread and the UI, and works the same for a
GStreamer pipeline and a hand-written decode loop. Continuous values
(position, volume) are not events; they are read when rendering.

**`load()` is non-blocking.** `iced_video_player::Video::new` blocks for up to
five seconds while the pipeline prerolls, so the backend runs it on a worker
thread and reports `PlayerEvent::Loaded` or `Error` from a later `tick()`. The
trait makes this the contract for every backend: state goes to `Loading`
immediately, nothing ever blocks the UI thread.

**The surface is an `iced::Element`, events travel as an opaque message.**
`view()` returns `Element<'_, SurfaceEvent>`. `SurfaceEvent` has a private
payload: the application maps it into its own message type and hands it back
through `on_surface_event()`. That is how a backend's widget talks to its own
state without any backend type leaking, and why a new backend can add event
kinds without breaking callers. iced itself is the one shared dependency: any
backend has to render into iced somehow.

**One state enum.** `PlaybackState` (`Idle`, `Loading`, `Buffering`, `Playing`,
`Paused`, `Ended`, `Failed(String)`) is the single answer to "what is the
player doing". Buffering and errors are states rather than separate flags so
they cannot contradict each other.

**Sources describe packaging, capabilities describe the backend.**
`MediaSource` is `Muxed` (one progressive file), `Manifest` (HLS/DASH) or
`Split` (separate audio and video URLs, which is how YouTube serves 1080p+).
`capabilities()` says which a backend accepts, so callers choose a stream it
can play instead of discovering it through a failed `load`.

**The surface draws only video.** Black backdrop, controls, spinner and error
text belong to the UI crate (`hh_ui::controls`). A backend that renders nothing
yet returns an empty element.

## What the GStreamer backend cannot do

Found while building it; each is a reason for the second backend.

- **No real buffering signal.** The widget drains the pipeline bus, so
  GStreamer's buffering messages are gone. `Buffering` is inferred: playback
  was requested and the position has not moved for 800 ms.
- **End-of-stream only arrives while the window is redrawn.** A hidden or
  minimised window gets no redraw, so `tick()` also treats a stall within
  500 ms of the duration as the end.
- **Seeking an adaptive (HLS) stream crashes inside GStreamer** (reproducible
  segfault, adaptivedemux2 1.28). `seek()` returns `PlayerError::Unsupported`
  for `Manifest` sources; replay after the end reopens the stream.
- **Resolution changes corrupt the picture.** The widget sizes its texture from
  the first frame. For `Manifest` sources the backend builds its own `playbin`
  with the sink caps pinned to 1280x720, so every variant is scaled to one size.
- **No split audio/video.** `playbin` takes one URI, so `Split` is rejected.
- **Variable-frame-rate files are rejected** by `iced_video_player`
  ("invalid framerate: 0"), e.g. some WebM files.
- **Duration is read once at load**; a stream that learns its length later
  keeps reporting the first value.

## The oxivideo backend

`OxiVideoBackend` (cargo feature `oxivideo`) is built on our fork of
<https://github.com/AdrianEddy/oxivideo>, checked out in `vendor/oxivideo`
(crate `gpu-video`). oxivideo decodes; it is not a player, so the backend
adds what a player needs around it:

| Concern | Where |
|---|---|
| Network, demux, decode | `gpu_video::Decoder`, one thread per input (`oxi/worker.rs`) |
| Audio output | cpal (`oxi/audio.rs`) |
| Clock and A/V sync | the sound card's consumption drives the clock (`oxi/shared.rs`) |
| Surface | an iced `shader` widget converting YUV 4:2:0 on the GPU (`oxi/surface.rs`) |

It accepts every `MediaSource`: one file, a video file plus an audio file
(`Split`), and HLS manifests, from which it plays the variant named by
`max_height`. All three can seek.

### Zero-copy display

Decoded frames normally go GPU, system memory, GPU: downloaded from the
decoder, then uploaded as textures. With NVDEC and wgpu on Vulkan they skip
the middle (`oxi/zerocopy.rs`). Linux and Windows share the code; the only
difference is how texture memory is named when it changes hands (a file
descriptor, which CUDA takes over, or an NT handle, which stays ours to
close). The Windows half has been type-checked but not yet run.

1. The decode thread sees its first hardware frame and asks for a pool of
   textures of that size.
2. The surface, which has the wgpu device, creates sixteen pairs of Vulkan
   images (luma, chroma) with exportable memory, wraps them as wgpu textures,
   and hands the decode thread their memory handles.
3. The decode thread imports them into the decoder's CUDA context. From then
   on every frame is copied GPU to GPU into a free pair and queued as a slot
   number; the surface draws that slot's textures.

With Direct3D 11 (Windows, a card that is not NVIDIA's) it runs the other way
round, since Direct3D cannot open memory Vulkan allocated: the surface makes
shared NV12 (or P010) textures with Direct3D on its own card, found by LUID,
imports them into Vulkan, and samples each plane through a view of its own
(`texture_plane_from_raw`, added to the vendored wgpu-hal, because iced
creates the device without wgpu's NV12 feature). The decode thread opens the
same textures on the decoder's device and copies each frame's slice of the
decoder's texture array in.

10-bit frames (P010) take every path too: their 16-bit samples are viewed as
byte pairs (`Rg8Unorm` luma, `Rgba8Unorm` chroma), which needs no wgpu
feature, and the shader joins each pair. Filtering the bytes apart and
joining them after is exact, both steps being linear.

Frames until the pool exists, and everything after any failure
take the copying path, so the feature can only ever fall back, not break
playback. `HH_ZEROCOPY=off` disables it. A slot returns to the pool when its
frame is dropped and rests for a few frames before reuse, because the GPU may
still be drawing from it.

### What the fork changes

Against upstream `e45ca79`, on branch `player`:

- Builds against a system FFmpeg found by pkg-config (upstream required a
  prebuilt one in `FFMPEG_DIR`), and pins the ffmpeg-next revision.
- `next_frame` is a loop that drains every decoder at the end of the input,
  survives a damaged packet, and reports read errors instead of spinning.
- `seek` flushes the decoders and seeks by a stream that is being decoded,
  which is what makes HLS inputs with extra renditions seekable.
- `DecoderOptions::interrupt` aborts blocking network I/O from another thread.
- Streams with `decode = false` are discarded in the demuxer, so the unused
  variants of an HLS manifest are not downloaded; `Stream::details` describes
  each stream (codec, size, bitrate, programs) so a caller can choose.
- Audio frames expose their format, and `AudioConverter` / `VideoConverter`
  turn decoded frames into interleaved `f32` and plain pixel planes.
- `DecoderOptions::read_ahead_bytes` demuxes ahead of the decoder on its own
  thread, so a network wait no longer stops the output of frames.
- `hwaccel` and `hwaccel_options` pick the hardware decoder type and the device
  (`d3d11va`, `vendor_id=0x8086`) instead of always trying CUDA first. When
  the card the player draws on is not an NVIDIA one, it decodes on that card
  (Direct3D 11 on Windows, VA-API on Linux), so frames do not cross between
  two cards.
- With hardware decoding, a codec whose first FFmpeg decoder has no hardware
  path (AV1: libdav1d) uses the one that has (FFmpeg's `av1`), and goes back
  to the first when no device opens.
- `VideoConverter` keeps a frame that needs no conversion by reference and
  hands its planes on with their row padding (`PlaneData::Frame`): no copy
  and no allocation per frame; the surface uploads the padded rows as they
  are.
- Hardware decoders run without frame threads, and frames report
  `is_hardware()` and expose their GPU memory through `get_gpu_plane()`.
- `Decoder::duration_us`, `util::set_backend_log_level`, and a working demo
  binary.

### Not done yet

- No switching between manifest variants while playing.
- A source with no audio device falls back to a wall clock without sound.
