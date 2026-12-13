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
close).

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

### The video layer (Windows)

Drawn in the window, every video frame redraws and presents the whole
window: 60 times a second for 60 fps video. Most of the graphics card's work
while a video plays was that, not decoding. So on Windows the picture goes to
the system compositor as a layer of its own, as browsers do
(`oxi/layer.rs`), and the window is drawn only when something in it changes.

1. Before the window opens, `prefer_video_layer` sets `HH_COMPOSITION=1`.
   Our copy of iced_wgpu (`vendor/iced_wgpu`, `window/composition.rs`) then
   draws the window with Direct3D 12 into a DirectComposition visual with
   premultiplied alpha, rather than into an opaque swap chain on the window.
   Beneath that visual sits an empty one for the video.
2. The decode thread copies each Direct3D 11 frame into a texture of its own,
   on the decoder's device; no Vulkan, no renderer involved.
3. A layer thread picks the frame due (`Shared::present`), puts it in a swap
   chain of the picture's own size and presents it. NV12 swap chains take the
   frame by plain copy and can become a hardware overlay; where the driver
   offers none (it did not on the test laptop) and for 10-bit frames, a small
   pixel shader (`oxi/layer.hlsl`) converts to BGRA. The video processor did
   the same job at 16 to 19% of the Intel video engine at 1080p60, more than
   drawing the whole window cost.
4. The compositor scales and places the swap chain where the widget is,
   letterboxed. The widget draws a transparent hole there instead of the
   picture, so controls, captions and notices stay on top. It no longer asks
   for a redraw per frame.
5. When the widget has not been drawn for 1.5 s (another page, scrolled
   away, the window minimised) the layer leaves the screen until it is.

With NVIDIA cards the decoder then uses Direct3D 11 too, since CUDA frames
cannot go to the layer. Measured with 1080p60 VP9 on a laptop (Intel Arc
drawing, Task Manager's 3D figure for the process): the example player went
from 12.3% to 7.0%, the app from 17.4% to 7.4%, the app drawing on the NVIDIA
card from 82.6% to 7.5%, and fullscreen to about 1%. Colours on the layer
match the window's to the pixel for BT.709 and BT.601, limited and full
range, 8- and 10-bit (solid-colour test clips, screenshots compared).

Anything that fails falls back: no visual, and the window is drawn with
Vulkan as before; no layer for a stream, and the picture is drawn in the
window (on Direct3D 12, by copying, as Vulkan's zero-copy import is not
there). `HH_LAYER=off` turns the layer off.

### The video layer on Wayland

The same idea on Linux (`oxi/layer_wayland.rs`), for VA-API decoding
(Intel, AMD). Not on by default yet: it builds and type-checks, but has not
been run on a real Wayland session. `HH_LAYER=1` asks for it.

1. `prefer_video_layer` sets `HH_COMPOSITION=1`; on Wayland our iced_wgpu
   then asks for premultiplied alpha and, when the surface offers it,
   publishes the window's `wl_display` and `wl_surface`
   (`composition::wayland`).
2. The decode thread makes VA surfaces of its own (`VaapiImporter::new_owned`)
   and copies each frame into one with the video processor, as the
   zero-copy path does into the renderer's buffers.
3. Each surface is exported once as dma-bufs (`vaExportSurfaceHandle`) and
   handed to the compositor through `zwp_linux_dmabuf_v1` as a `wl_buffer`.
4. A layer thread, on its own queue on the window's display, attaches the
   buffer of the frame due to a desynchronised subsurface placed below the
   window, and lets `wp_viewporter` scale it to the widget. The window
   leaves the same transparent hole as on Windows, and is opened
   transparent (`transparent_window`): an opaque one would mark its whole
   surface opaque, and the compositor could skip drawing the layer. A slot
   goes back to the decoder once the compositor releases its buffer.

The buffers are made with `create`, not `create_immed`, and before the
subsurface exists: the connection is the window's, and a protocol error
would close the window rather than fall back.

The compositor needs `wl_subcompositor`, `wp_viewporter` and
`zwp_linux_dmabuf_v1` version 2 or later; without them, or with any failure,
the picture is drawn in the window as before. WSL cannot try it: WSLg's
compositor offers no `zwp_linux_dmabuf_v1`, and Mesa's d3d12 VA-API driver
does not start there.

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
- The Wayland layer has not been run (see above).
