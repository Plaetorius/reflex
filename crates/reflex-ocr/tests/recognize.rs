//! Vision on generated images: known text at known places, light and dark,
//! several fonts and sizes, English and French. Every test skips with a
//! message when Vision is unavailable.

#![cfg(target_os = "macos")]

mod common;

use common::{near, render, to_rgba, Text, DARK, LIGHT};
use reflex_ocr::{
    find_text, locate_in_capture, recognize, DisplayInfo, FakeScreenSource, Image, PixelFormat,
    PixelRect, PointRect, RecognizeOptions, ScreenSource, TextLine, TextMatch,
};

fn t<'a>(text: &'a str, font: &'a str, size: f64, x: f64, top: f64) -> Text<'a> {
    Text {
        text,
        font,
        size,
        x,
        top,
    }
}

fn english() -> Vec<Text<'static>> {
    vec![
        t("Send message", "Helvetica", 28.0, 40.0, 40.0),
        t("Archive", "Menlo", 22.0, 560.0, 44.0),
        t("Open recent file", "Times New Roman", 32.0, 40.0, 130.0),
        t("Quarterly report 2026", "Georgia", 24.0, 40.0, 230.0),
        t("Next meeting at noon", "Avenir Next", 18.0, 520.0, 236.0),
    ]
}

fn french() -> Vec<Text<'static>> {
    vec![
        t("Préférences système", "Helvetica", 30.0, 40.0, 40.0),
        t("Télécharger le fichier", "Georgia", 26.0, 40.0, 130.0),
        t("Ça a été déplacé", "Times New Roman", 30.0, 40.0, 220.0),
        t("Paramètres réseau", "Avenir Next", 22.0, 500.0, 46.0),
    ]
}

/// The recognised line whose text is `want`, ignoring case.
fn line<'a>(lines: &'a [TextLine], want: &str) -> &'a TextLine {
    lines
        .iter()
        .find(|l| l.text.trim().eq_ignore_ascii_case(want))
        .unwrap_or_else(|| {
            let got: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
            panic!("{want:?} not recognised; got {got:?}")
        })
}

/// Edge tolerance: 40% of the font size. Vision's boxes are meant for
/// display (they pad descenders), and the drawn box is the font's
/// ascent-to-descent, not ink.
fn tol(size: f64) -> f64 {
    (size * 0.4).max(6.0)
}

fn check_all(lines: &[TextLine], texts: &[Text], boxes: &[PixelRect]) {
    for (text, want) in texts.iter().zip(boxes) {
        let got = line(lines, text.text);
        assert!(
            near(&got.bbox, want, tol(text.size)),
            "{:?}: box {:?}, drawn {:?}",
            text.text,
            got.bbox,
            want
        );
        assert!(got.confidence > 0.3, "{:?}: {}", text.text, got.confidence);
    }
}

#[test]
fn english_light() {
    require_vision!();
    let texts = english();
    let (img, boxes) = render(900, 300, 1.0, LIGHT, &texts);
    let lines = recognize(&img, &RecognizeOptions::default()).unwrap();
    check_all(&lines, &texts, &boxes);
}

#[test]
fn english_dark() {
    require_vision!();
    let texts = english();
    let (img, boxes) = render(900, 300, 1.0, DARK, &texts);
    let lines = recognize(&img, &RecognizeOptions::default()).unwrap();
    check_all(&lines, &texts, &boxes);
}

#[test]
fn french_accents_light_and_dark() {
    require_vision!();
    let texts = french();
    for theme in [LIGHT, DARK] {
        let (img, boxes) = render(900, 300, 1.0, theme, &texts);
        let lines = recognize(&img, &RecognizeOptions::default()).unwrap();
        // Accents are kept exactly.
        check_all(&lines, &texts, &boxes);
    }
}

#[test]
fn rgba_and_bgra_read_the_same() {
    require_vision!();
    let (img, _) = render(900, 300, 1.0, LIGHT, &english());
    let a = recognize(&img, &RecognizeOptions::default()).unwrap();
    let b = recognize(&to_rgba(&img), &RecognizeOptions::default()).unwrap();
    let ta: Vec<&str> = a.iter().map(|l| l.text.as_str()).collect();
    let tb: Vec<&str> = b.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(ta, tb);
}

#[test]
fn padded_rows_are_read() {
    require_vision!();
    let texts = [t("Padded rows", "Helvetica", 32.0, 20.0, 20.0)];
    let (img, boxes) = render(400, 80, 1.0, LIGHT, &texts);
    let bpr = img.width() * 4 + 64;
    let mut px = vec![0u8; bpr * img.height()];
    for row in 0..img.height() {
        let src = &img.pixels()[row * img.width() * 4..(row + 1) * img.width() * 4];
        px[row * bpr..row * bpr + src.len()].copy_from_slice(src);
    }
    let padded =
        Image::with_stride(img.width(), img.height(), bpr, PixelFormat::Bgra, 1.0, px).unwrap();
    let lines = recognize(&padded, &RecognizeOptions::default()).unwrap();
    check_all(&lines, &texts, &boxes);
}

#[test]
fn fast_level_reads_large_text() {
    require_vision!();
    let texts = [
        t("Send message", "Helvetica", 32.0, 40.0, 30.0),
        t("Open recent file", "Georgia", 32.0, 40.0, 120.0),
    ];
    let (img, boxes) = render(700, 200, 1.0, LIGHT, &texts);
    let lines = recognize(&img, &RecognizeOptions::fast()).unwrap();
    check_all(&lines, &texts, &boxes);
}

#[test]
fn blank_image_has_no_text() {
    require_vision!();
    let (img, _) = render(300, 200, 1.0, DARK, &[]);
    assert!(recognize(&img, &RecognizeOptions::default())
        .unwrap()
        .is_empty());
}

#[test]
fn word_boxes_lie_inside_their_line() {
    require_vision!();
    let texts = [t("Send this message now", "Helvetica", 30.0, 30.0, 30.0)];
    let (img, _) = render(600, 100, 1.0, LIGHT, &texts);
    let lines = recognize(&img, &RecognizeOptions::default()).unwrap();
    let l = line(&lines, "Send this message now");
    assert_eq!(l.words.len(), 4, "{:?}", l.words);
    for w in l.words.windows(2) {
        assert!(w[0].bbox.x < w[1].bbox.x, "{:?}", l.words);
    }
    for w in &l.words {
        assert!(w.bbox.x >= l.bbox.x - 2.0 && w.bbox.right() <= l.bbox.right() + 2.0);
    }
}

#[test]
fn find_text_on_recognised_lines() {
    require_vision!();
    let texts = [
        t("Inbox", "Helvetica", 26.0, 30.0, 20.0),
        t("Send message", "Helvetica", 26.0, 30.0, 80.0),
        t("Draft", "Georgia", 26.0, 30.0, 140.0),
        t("Draft", "Georgia", 26.0, 400.0, 140.0),
        t("Préférences", "Avenir Next", 26.0, 400.0, 20.0),
    ];
    let (img, boxes) = render(700, 200, 1.0, LIGHT, &texts);
    let lines = recognize(&img, &RecognizeOptions::default()).unwrap();
    let words = |s: &str| -> Vec<String> { s.split_whitespace().map(String::from).collect() };

    // A word inside a line gets its own box, right of "Send".
    match find_text(&lines, &words("the message button")) {
        TextMatch::Found { bbox, text } => {
            assert_eq!(text, "Send message");
            let line = &boxes[1];
            assert!(bbox.x > line.x + line.width * 0.3, "{bbox:?} vs {line:?}");
            assert!(
                (bbox.right() - line.right()).abs() <= tol(26.0),
                "{bbox:?} vs {line:?}"
            );
        }
        other => panic!("{other:?}"),
    }
    // Spoken without accents.
    assert!(matches!(
        find_text(&lines, &words("preferences")),
        TextMatch::Found { .. }
    ));
    // Twice on screen.
    match find_text(&lines, &words("draft")) {
        TextMatch::Ambiguous { candidates } => {
            assert_eq!(candidates.len(), 2);
            assert!(candidates[0].bbox.x < candidates[1].bbox.x);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(find_text(&lines, &words("archive")), TextMatch::NotFound);
}

#[test]
fn locate_maps_to_points_on_a_retina_display_left_of_main() {
    require_vision!();
    // A 600x200 pt display at (-600, -100), Retina: a 1200x400 px image.
    // "Archive" drawn at 40 px (20 pt) left, 100 px (50 pt) top, 48 px
    // (24 pt) high.
    let texts = [
        t("Inbox", "Helvetica", 48.0, 40.0, 20.0),
        t("Archive", "Helvetica", 48.0, 40.0, 100.0),
    ];
    let (img, boxes) = render(1200, 400, 2.0, DARK, &texts);
    let frame = PointRect::new(-600.0, -100.0, 600.0, 200.0);
    let src = FakeScreenSource::new().with_display(
        DisplayInfo {
            id: 7,
            frame,
            scale: 2.0,
        },
        img,
    );
    let capture = src.capture_display(7).unwrap();
    let found = locate_in_capture(
        &capture,
        &["archive".to_string()],
        &RecognizeOptions::default(),
    )
    .unwrap();
    let TextMatch::Found { bbox, text } = found else {
        panic!("{found:?}");
    };
    assert_eq!(text, "Archive");
    let want = PointRect::new(
        frame.x + boxes[1].x / 2.0,
        frame.y + boxes[1].y / 2.0,
        boxes[1].width / 2.0,
        boxes[1].height / 2.0,
    );
    let tol = 24.0 * 0.4;
    assert!((bbox.x - want.x).abs() < tol, "{bbox:?} vs {want:?}");
    assert!((bbox.y - want.y).abs() < tol, "{bbox:?} vs {want:?}");
    assert!((bbox.x + bbox.width - want.x - want.width).abs() < tol);
    assert!((bbox.y + bbox.height - want.y - want.height).abs() < tol);
    assert!(bbox.x < 0.0 && bbox.y < 0.0);

    // A window region of that display: only "Inbox" is in it.
    let window = PointRect::new(-600.0, -100.0, 300.0, 40.0);
    let capture = src.capture_area(window).unwrap();
    assert_eq!((capture.image.width(), capture.image.height()), (600, 80));
    let found =
        locate_in_capture(&capture, &["inbox".into()], &RecognizeOptions::default()).unwrap();
    assert!(matches!(found, TextMatch::Found { .. }), "{found:?}");
    let found =
        locate_in_capture(&capture, &["archive".into()], &RecognizeOptions::default()).unwrap();
    assert_eq!(found, TextMatch::NotFound);
}

/// Prints recognition times on the generated images. Machine-dependent;
/// run with `cargo test -p reflex-ocr --test recognize -- --ignored
/// --nocapture timings`.
#[test]
#[ignore]
fn timings() {
    require_vision!();
    let cases: Vec<(&str, usize, usize, Vec<Text>)> = vec![
        ("english 900x300", 900, 300, english()),
        ("french 900x300", 900, 300, french()),
        (
            "retina-size 3024x1964, 5 lines",
            3024,
            1964,
            english()
                .into_iter()
                .map(|mut x| {
                    x.size *= 2.0;
                    x.x *= 2.0;
                    x.top *= 2.0;
                    x
                })
                .collect(),
        ),
    ];
    for (name, w, h, texts) in cases {
        let (img, _) = render(w, h, 1.0, LIGHT, &texts);
        for (label, opts) in [
            ("accurate", RecognizeOptions::default()),
            (
                "accurate, no word boxes",
                RecognizeOptions {
                    word_boxes: false,
                    ..RecognizeOptions::default()
                },
            ),
            ("fast", RecognizeOptions::fast()),
        ] {
            // One warm-up run, then the median of five.
            recognize(&img, &opts).unwrap();
            let mut ms: Vec<f64> = (0..5)
                .map(|_| {
                    let start = std::time::Instant::now();
                    recognize(&img, &opts).unwrap();
                    start.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            ms.sort_by(f64::total_cmp);
            println!("{name}, {label}: median {:.0} ms (min {:.0})", ms[2], ms[0]);
        }
    }
}
