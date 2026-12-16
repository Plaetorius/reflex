# reflex-ocr

On-device text locator for Reflex. It is the fallback for "draw around …" (D55) when the element has no accessibility node: a canvas, an image, some web content. It reads text with Apple's Vision framework on this machine. Nothing leaves the machine, and no model is downloaded.

## What it does

1. `recognize(&Image, &RecognizeOptions) -> Result<Vec<TextLine>, OcrError>`
   - Input is an in-memory RGBA or BGRA buffer, with its width, height, row stride and scale.
   - Each `TextLine` has the text, a box in image pixels (top-left origin), Vision's confidence and per-word boxes.
   - It uses `VNRecognizeTextRequest` through the `objc2-vision` bindings, the same objc2 family the workspace already uses for AppKit and Accessibility.
   - Languages are `en-US` and `fr-FR`, in accurate mode by default. `RecognizeOptions::fast()` gives fast mode.
2. `find_text(&[TextLine], &[String]) -> TextMatch`
   - The result is `Found { bbox, text }`, `Ambiguous { candidates }` (at most 5, in reading order) or `NotFound`.
   - Words are normalised the same way as in `reflex-app`'s accessibility locator: `reflex_match::normalize` words, numbers folded, accents folded, stopwords dropped. A fuzzy match absorbs a plural, a prefix, or a small OCR slip.
   - Every description word must be found within one line. Role words (`button`, `champ`, …) are optional, because a picture has no roles.
   - When word boxes are known, the box covers only the matched words.
   - Only a clear lead counts as `Found`. The same text twice on screen is `Ambiguous`.
3. `pixel_to_screen` and `rect_to_screen` turn image pixels into global screen points.
   - The calibration is Freefall's: `gx = area.x + (px + 0.5) * area.width / image_width`, and the same for y.
   - The result is in Quartz global points (top-left origin, y down). The origin may be negative on a second display.
   - The mapping works for Retina, downscaled and window-region images.
4. `ScreenSource` is a trait for capturing one display or one area (a window's frame). Two implementations exist:
   - `FakeScreenSource` serves tests. It returns images it was given and never touches the screen.
   - `MacScreenSource` uses ScreenCaptureKit and needs the `capture` cargo feature, which is off by default. It is compiled but has never been run.
5. `locate_in_capture(&Capture, words, opts)` chains steps 1 to 3 and returns a `TextMatch<PointRect>`.

## What it never does

- **Capture is off by default.** The `capture` feature must stay off until the human has granted Screen Recording to Reflex and given the go-ahead. No test captures the real screen. Every test image is drawn in memory with CoreGraphics and CoreText.
- **Pixels and text stay in memory.** Captured pixels are never written to disk or logged. `Image`'s `Debug` prints the size only. Recognised text is returned to the caller and stored nowhere.
- **Secure fields are the caller's check.** The caller must refuse to capture a window that holds a secure (password) field. This crate does not check for one.
- **No network, no model download, no cloud call.**
- **No input to apps.** It never clicks, types or drives an app.

## Measured recognition time

These numbers were measured once on an Apple M4, while the machine was heavily loaded (load average about 64 from parallel builds). They depend on the machine. Each figure is the median of 5 runs after one warm-up run, on the generated test images.

| Image | Accurate | Accurate, no word boxes | Fast |
|---|---|---|---|
| 900x300, 5 English lines | 42 ms | 42 ms | 15 ms |
| 900x300, 4 French lines | 45 ms | 44 ms | 18 ms |
| 3024x1964 (Retina-size), 5 lines | 67 ms | 65 ms | 31 ms |

The first Vision call in a process is much slower, because Vision loads its models (seconds under load). A caller should warm it up off the critical path.

To measure again:

```
cargo test -p reflex-ocr --test recognize -- --ignored --nocapture timings
```

## Tests

Run `cargo test -p reflex-ocr`. The Vision tests skip with a `SKIPPED:` message when Vision text recognition is unavailable (for example, not macOS).
