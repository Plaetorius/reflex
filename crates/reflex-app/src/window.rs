//! Window commands for the front window of the front app or of an app the
//! request names: "minimise this TextEdit window", "put Notes in full
//! screen", "move the Safari window to the left half", "maximise System
//! Settings", "open a new Finder window".
//!
//! Tier 1, no model: a request is read as a window command only when every
//! word of it is accounted for (the command's own words, an app's name, and
//! a few words that name nothing: "the", "this", "window", "put", "move",
//! ...). A request with any other word ("minimise all windows", "close the
//! second window", "a new window with example.org in it") is not one, and
//! goes on as before. Each command runs a global routine of the store
//! (`window.minimize`, `window.left_half`, ...: one direct accessibility
//! call, no key) on the named app's front window; the app is never
//! launched or brought forward for it, and an app that does not run is
//! told, not opened. Closing a window is not here: "close this window"
//! stays the shadow routine that asks every time.

/// One window command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowOp {
    /// `AXMinimized` on.
    Minimize,
    /// The first minimised window back.
    Restore,
    /// `AXFullScreen` on.
    FullScreen,
    /// `AXFullScreen` off.
    ExitFullScreen,
    /// The left half of the display.
    LeftHalf,
    /// The right half.
    RightHalf,
    /// The top half.
    TopHalf,
    /// The bottom half.
    BottomHalf,
    /// The whole display, not full screen.
    Maximize,
    /// Centred, same size.
    Center,
    /// The app's "New Window" menu item, pressed by accessibility.
    NewWindow,
}

impl WindowOp {
    /// The id of the store's global routine that does it (its call name).
    pub fn routine(self) -> &'static str {
        match self {
            WindowOp::Minimize => "window.minimize",
            WindowOp::Restore => "window.restore",
            WindowOp::FullScreen => "window.full_screen",
            WindowOp::ExitFullScreen => "window.exit_full_screen",
            WindowOp::LeftHalf => "window.left_half",
            WindowOp::RightHalf => "window.right_half",
            WindowOp::TopHalf => "window.top_half",
            WindowOp::BottomHalf => "window.bottom_half",
            WindowOp::Maximize => "window.maximize",
            WindowOp::Center => "window.center",
            WindowOp::NewWindow => "window.new_by_menu",
        }
    }

    /// The sentence shown for it, with the app's display name.
    pub fn sentence(self, app: &str) -> String {
        match self {
            WindowOp::Minimize => format!("Minimize {app}'s window"),
            WindowOp::Restore => format!("Bring back {app}'s minimized window"),
            WindowOp::FullScreen => format!("Put {app}'s window in full screen"),
            WindowOp::ExitFullScreen => format!("Take {app}'s window out of full screen"),
            WindowOp::LeftHalf => format!("Move {app}'s window to the left half"),
            WindowOp::RightHalf => format!("Move {app}'s window to the right half"),
            WindowOp::TopHalf => format!("Move {app}'s window to the top half"),
            WindowOp::BottomHalf => format!("Move {app}'s window to the bottom half"),
            WindowOp::Maximize => format!("Make {app}'s window fill the screen"),
            WindowOp::Center => format!("Center {app}'s window"),
            WindowOp::NewWindow => format!("Open a new {app} window"),
        }
    }
}

/// A request read as a window command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowCommand {
    /// What to do.
    pub op: WindowOp,
    /// The words that name the app, as said (lower case), when the request
    /// names one; else the app in front.
    pub app: Option<String>,
}

/// Words that name nothing around a window command.
const GLUE: &[&str] = &[
    "the",
    "this",
    "that",
    "my",
    "a",
    "an",
    "current",
    "front",
    "frontmost",
    "active",
    "to",
    "on",
    "in",
    "into",
    "of",
    "it",
    "its",
    "window",
    "screen",
    "mode",
    "please",
    "put",
    "move",
    "make",
    "go",
    "set",
    "send",
    "place",
    "get",
    "turn",
    "can",
    "you",
    "could",
    "would",
    "will",
    "me",
    "for",
    "now",
    "just",
    "so",
    "whole",
    "half",
    "side",
    "and",
    "hey",
    "kindly",
    "ok",
    "okay",
    "um",
    "uh",
    "er",
    "s",
    "take",
];

/// The longest app name in `words`, up to three words: its start, length
/// and words.
fn app_in(words: &[String], is_app: &dyn Fn(&str) -> bool) -> Option<(usize, usize, String)> {
    for len in (1..=3).rev() {
        for start in 0..words.len().saturating_sub(len - 1) {
            let name = words[start..start + len].join(" ");
            // A glue word alone ("window", "screen") never names an app.
            if len == 1 && (GLUE.contains(&name.as_str()) || op_word(&name)) {
                continue;
            }
            if is_app(&name) {
                return Some((start, len, name));
            }
        }
    }
    None
}

fn op_word(w: &str) -> bool {
    matches!(
        w,
        "minimize"
            | "minimise"
            | "minimized"
            | "minimised"
            | "unminimize"
            | "unminimise"
            | "restore"
            | "full"
            | "fullscreen"
            | "exit"
            | "leave"
            | "out"
            | "off"
            | "maximize"
            | "maximise"
            | "fill"
            | "left"
            | "right"
            | "top"
            | "bottom"
            | "snap"
            | "tile"
            | "center"
            | "centre"
            | "new"
            | "open"
            | "back"
            | "bring"
    )
}

/// Reads `text` as a window command, or `None`. `is_app` says whether a
/// lower-case name (one to three words) names an app.
pub fn parse(text: &str, is_app: &dyn Fn(&str) -> bool) -> Option<WindowCommand> {
    let mut words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    // "full-screen" and "full screen" read the same.
    for w in words.iter_mut() {
        if w == "fullscreen" {
            *w = "full".into();
        }
    }
    let app = app_in(&words, is_app);
    if let Some((start, len, _)) = &app {
        words.drain(*start..*start + *len);
    }
    let has = |w: &str| words.iter().any(|x| x == w);
    let any = |ws: &[&str]| ws.iter().any(|w| has(w));
    // "left half", "left side", or "snap/tile … left" (the other words
    // are checked below to be glue).
    let side_word = |side: &str| {
        words
            .windows(2)
            .any(|p| p[0] == side && (p[1] == "half" || p[1] == "side"))
            || (any(&["snap", "tile"]) && has(side))
    };
    let op = if has("full") {
        if !words.windows(2).any(|p| p[0] == "full" && p[1] == "screen")
            && !text.to_lowercase().contains("fullscreen")
        {
            return None;
        }
        if any(&["exit", "leave", "out", "off"]) {
            WindowOp::ExitFullScreen
        } else {
            WindowOp::FullScreen
        }
    } else if any(&["unminimize", "unminimise"]) || (has("restore") && has("window")) {
        WindowOp::Restore
    } else if any(&["minimize", "minimise", "minimized", "minimised"]) {
        WindowOp::Minimize
    } else if any(&["maximize", "maximise"]) || (has("fill") && has("screen")) {
        WindowOp::Maximize
    } else if side_word("left") {
        WindowOp::LeftHalf
    } else if side_word("right") {
        WindowOp::RightHalf
    } else if side_word("top") {
        WindowOp::TopHalf
    } else if side_word("bottom") {
        WindowOp::BottomHalf
    } else if any(&["center", "centre"]) && (has("window") || app.is_some()) {
        WindowOp::Center
    } else if words.windows(2).any(|p| p[0] == "new" && p[1] == "window") {
        WindowOp::NewWindow
    } else {
        return None;
    };
    // Every word accounted for.
    let own: &[&str] = match op {
        WindowOp::Minimize => &["minimize", "minimise", "minimized", "minimised"],
        WindowOp::Restore => &["unminimize", "unminimise", "restore", "bring", "back"],
        WindowOp::FullScreen => &["full", "enter"],
        WindowOp::ExitFullScreen => &["full", "exit", "leave", "out", "off"],
        WindowOp::LeftHalf => &["left", "snap", "tile"],
        WindowOp::RightHalf => &["right", "snap", "tile"],
        WindowOp::TopHalf => &["top", "snap", "tile"],
        WindowOp::BottomHalf => &["bottom", "snap", "tile"],
        WindowOp::Maximize => &["maximize", "maximise", "fill"],
        WindowOp::Center => &["center", "centre"],
        WindowOp::NewWindow => &["new", "open"],
    };
    if !words
        .iter()
        .all(|w| GLUE.contains(&w.as_str()) || own.contains(&w.as_str()))
    {
        return None;
    }
    // A bare "window" or "full screen" with nothing else is the matcher's.
    Some(WindowCommand {
        op,
        app: app.map(|(_, _, name)| name),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_app(name: &str) -> bool {
        matches!(
            name,
            "notes" | "apple notes" | "textedit" | "system settings" | "safari" | "finder"
        )
    }

    fn read(text: &str) -> Option<(WindowOp, Option<String>)> {
        parse(text, &is_app).map(|c| (c.op, c.app))
    }

    #[test]
    fn window_commands_for_a_named_or_the_front_app() {
        use WindowOp::*;
        let app = |s: &str| Some(s.to_owned());
        for (text, op, named) in [
            ("minimise this textedit window", Minimize, app("textedit")),
            ("minimize system settings", Minimize, app("system settings")),
            ("put notes in full screen", FullScreen, app("notes")),
            (
                "make apple notes full-screen",
                FullScreen,
                app("apple notes"),
            ),
            (
                "take notes out of full screen",
                ExitFullScreen,
                app("notes"),
            ),
            ("exit full screen in safari", ExitFullScreen, app("safari")),
            (
                "move the safari window to the left half",
                LeftHalf,
                app("safari"),
            ),
            ("snap this window to the right", RightHalf, None),
            (
                "put finder on the top half of the screen",
                TopHalf,
                app("finder"),
            ),
            ("bottom half please", BottomHalf, None),
            ("maximise the textedit window", Maximize, app("textedit")),
            ("make notes fill the screen", Maximize, app("notes")),
            ("centre the notes window", Center, app("notes")),
            ("open a new finder window", NewWindow, app("finder")),
            ("new window in safari", NewWindow, app("safari")),
            ("unminimise the notes window", Restore, app("notes")),
        ] {
            assert_eq!(read(text), Some((op, named)), "{text}");
        }
    }

    #[test]
    fn a_request_that_says_more_is_not_a_window_command() {
        for text in [
            "minimise all windows",
            "close this window",
            "close the second finder window",
            "open a new safari window with example.org in it",
            "new private window in safari",
            "center the text",
            "scroll to the left",
            "turn left",
            "go to the top of the page",
            "full report",
            "zoom in",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
