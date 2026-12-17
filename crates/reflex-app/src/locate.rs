//! "Draw around the send button", "circle the search field", "point at the
//! third row", "draw around my next meeting in my calendar": finding one
//! element on screen from a spoken description, so the pointer can draw a
//! loop around it. Pure, local and model-free: no clock is read, no app is
//! touched, nothing is stored.
//!
//! The flow a caller runs:
//!
//! 1. [`parse_locate`] the text. `None` means it is not a locate command
//!    (`open notes`, `show me my notes`), and the text goes on to the usual
//!    matcher.
//! 2. Pick the app: [`LocateRequest::app`] when the user named one (`in my
//!    calendar`, `dans notes`), else the frontmost app. When the named part
//!    is no app the caller knows, [`LocateRequest::app_as_place`] turns it
//!    back into description words (`the photo in the email`).
//! 3. Take an accessibility snapshot ([`AxTree`]) of that app.
//! 4. [`find`] (or [`find_with_frames`], which also drops zero-size
//!    elements and orders ordinals by position) with the local time `now`
//!    ([`CivilTime::now_local`]). [`LocateOutcome::Found`] holds the
//!    element's path in the snapshot and a label to show;
//!    [`LocateOutcome::Ambiguous`] up to five labels to ask about;
//!    [`LocateOutcome::NotFound`] means say so.
//! 5. Read that element's frame at draw time
//!    (`reflex_ax::FrameTarget::Path`), and send a `circle {x, y, w, h,
//!    label}` event. No coordinate is ever stored or returned here: frames
//!    read for ranking are used and dropped.
//!
//! Safety rules kept here: a secure (password) field is found by its title
//! only and labelled by its title, never its value; nothing in the menu bar
//! or in a menu is ever returned.

use reflex_ax::{Frame, FrameReader, FrameTarget};
use reflex_match::normalize::{fold_numbers, normalize, raw_words};
use reflex_match::phonetic::edit_distance;
use reflex_types::{AxNode, AxTree};

/// The most labels [`LocateOutcome::Ambiguous`] carries.
pub const MAX_CANDIDATES: usize = 5;

/// The longest label returned, in characters.
const MAX_LABEL_CHARS: usize = 60;

/// The most frames [`find_with_frames`] reads for one request.
const MAX_FRAME_READS: usize = 300;

/// How the user asked for the element to be shown. The pointer may draw
/// the same loop for all of them; the caller decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    /// "draw around", "circle", "entoure".
    Circle,
    /// "highlight", "surligne", "mets en évidence".
    Highlight,
    /// "point at", "point to", "pointe".
    Point,
    /// "show me where … is", "where is", "où est", "montre-moi".
    Show,
}

/// Which of several matching elements is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ordinal {
    /// The n-th, counted from 1 ("first", "third", "3rd", "row 3").
    Nth(usize),
    /// "last", "bottom", "dernier": the bottom-most.
    Last,
    /// "latest", "newest", "most recent": the bottom-most, as in a chat;
    /// for an email the top-most (a mailbox lists the newest first).
    Latest,
    /// "next", "upcoming", "prochain": the next event in time. Ignored for
    /// anything that is not an event.
    Next,
}

/// A parsed locate command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocateRequest {
    /// How the user asked.
    pub gesture: Gesture,
    /// The description, as normalized words: lowercase, accents folded,
    /// articles and the ordinal removed, role words kept (`["send",
    /// "button"]`).
    pub words: Vec<String>,
    /// The named app part, as normalized words joined by spaces
    /// (`"calendar"` from `in my calendar`). `None`: use the frontmost app.
    pub app: Option<String>,
    /// The ordinal, if one was said.
    pub ordinal: Option<Ordinal>,
    /// The description with the ordinal word left in place, for labels
    /// such as `First name` that only look like an ordinal.
    pub spoken: Vec<String>,
}

impl LocateRequest {
    /// The description words joined by spaces.
    pub fn description(&self) -> String {
        self.words.join(" ")
    }

    /// True for "(my) next meeting / event / appointment / call" and
    /// "prochaine réunion", "prochain rendez-vous": resolved by
    /// [`next_event`].
    pub fn is_next_event(&self) -> bool {
        self.ordinal == Some(Ordinal::Next) && is_event_description(&self.words)
    }

    /// The same request for one of the labels it was ambiguous between
    /// (the answer to "Which one?"): the label's words, with this
    /// request's role words, no ordinal, the same app.
    pub fn for_label(&self, label: &str) -> LocateRequest {
        let mut words = text_words(label);
        let mut i = 0;
        while i < self.words.len() {
            match role_at(&self.words, i) {
                Some((_, len)) => {
                    for w in &self.words[i..i + len] {
                        if !words.contains(w) {
                            words.push(w.clone());
                        }
                    }
                    i += len;
                }
                None => i += 1,
            }
        }
        LocateRequest {
            gesture: self.gesture,
            spoken: words.clone(),
            words,
            app: self.app.clone(),
            ordinal: None,
        }
    }

    /// The gesture as one lowercase word, for a record: `circle`,
    /// `highlight`, `point` or `show`.
    pub fn verb(&self) -> &'static str {
        match self.gesture {
            Gesture::Circle => "circle",
            Gesture::Highlight => "highlight",
            Gesture::Point => "point",
            Gesture::Show => "show",
        }
    }

    /// What was searched for, for "I looked in … for: latest, message": the
    /// description as said (ordinal included), filler and app name left
    /// out.
    pub fn searched(&self) -> String {
        self.spoken.join(", ")
    }

    /// The same request without the words of `name` (an app's name, the
    /// app in front): its whole name or its first words, said together.
    /// Unchanged when they are not there, or when nothing else would be left.
    pub fn drop_name(&self, name: &str) -> LocateRequest {
        let name = text_words(name);
        for k in (1..=name.len()).rev() {
            let part = &name[..k];
            if part.iter().all(|w| w.chars().count() < 2) {
                continue;
            }
            let Some(at) = find_run(&self.words, part) else {
                continue;
            };
            if self.words.len() == k {
                return self.clone();
            }
            let mut out = self.clone();
            out.words.drain(at..at + k);
            if let Some(at) = find_run(&out.spoken, part) {
                out.spoken.drain(at..at + k);
            }
            return out;
        }
        self.clone()
    }

    /// Runs of one to three words said right before a kind of list item
    /// ("my latest Slack message"): each may name an app. Longest first,
    /// as `(start, end)` in [`LocateRequest::words`].
    pub fn app_spans(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (at, kind) in split_roles(&self.words).0 {
            if !is_list_kind(kind) {
                continue;
            }
            for len in (1..=3.min(at)).rev() {
                out.push((at - len, at));
            }
        }
        out
    }

    /// The same request with `words[start..end]` read as the app's name.
    pub fn with_app_span(&self, start: usize, end: usize) -> LocateRequest {
        let mut out = self.clone();
        let span: Vec<String> = out.words.drain(start..end).collect();
        if let Some(at) = find_run(&out.spoken, &span) {
            out.spoken.drain(at..at + span.len());
        }
        out.app = Some(span.join(" "));
        out
    }

    /// The same request with the named app part read as part of the
    /// description: for when [`LocateRequest::app`] names no known app.
    pub fn app_as_place(&self) -> LocateRequest {
        let mut out = self.clone();
        if let Some(app) = out.app.take() {
            for w in app.split_whitespace() {
                out.words.push(w.to_owned());
                out.spoken.push(w.to_owned());
            }
        }
        out
    }
}

/// What [`find`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocateOutcome {
    /// One element: its path from the snapshot root (as
    /// [`AxNode::at_path`] takes it) and a label to show.
    Found {
        /// Child indexes from `tree.root`.
        path: Vec<usize>,
        /// What the element is called on screen (never a secure value).
        label: String,
    },
    /// Several elements fit equally well: up to [`MAX_CANDIDATES`] labels.
    Ambiguous {
        /// Labels of the candidates, in document order; a label shared by
        /// two gets its nearest labelled ancestor in parentheses.
        candidates: Vec<String>,
    },
    /// Nothing fits, or only something the pointer may not show.
    NotFound,
}

/// A local wall-clock date and time to the minute. Ordered in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CivilTime {
    /// Year, e.g. 2026.
    pub year: i32,
    /// Month, 1 to 12.
    pub month: u32,
    /// Day of the month, from 1.
    pub day: u32,
    /// Hour, 0 to 23.
    pub hour: u32,
    /// Minute, 0 to 59.
    pub minute: u32,
}

impl CivilTime {
    /// A date and time; `None` when it does not exist.
    pub fn new(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> Option<CivilTime> {
        let ok = (1..=12).contains(&month)
            && day >= 1
            && day <= days_in_month(year, month)
            && hour < 24
            && minute < 60;
        ok.then_some(CivilTime {
            year,
            month,
            day,
            hour,
            minute,
        })
    }

    /// This Mac's local time now. The only clock read in this module, for
    /// the caller; everything else takes `now` as a parameter.
    pub fn now_local() -> Option<CivilTime> {
        // SAFETY: `time` with a null pointer only returns the time; the
        // `tm` is a plain struct filled by `localtime_r`, which is
        // thread-safe.
        unsafe {
            let now = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            if libc::localtime_r(&now, &mut tm).is_null() {
                return None;
            }
            CivilTime::new(
                tm.tm_year + 1900,
                u32::try_from(tm.tm_mon + 1).ok()?,
                u32::try_from(tm.tm_mday).ok()?,
                u32::try_from(tm.tm_hour).ok()?,
                u32::try_from(tm.tm_min).ok()?,
            )
        }
    }

    /// True when both fall on the same calendar day.
    pub fn same_day(&self, other: &CivilTime) -> bool {
        (self.year, self.month, self.day) == (other.year, other.month, other.day)
    }

    /// The same time of day, `days` days later (or earlier when negative).
    pub fn plus_days(&self, days: i64) -> CivilTime {
        let (year, month, day) =
            civil_from_days(days_from_civil(self.year, self.month, self.day) + days);
        CivilTime {
            year,
            month,
            day,
            ..*self
        }
    }

    fn at(&self, hour: u32, minute: u32) -> CivilTime {
        CivilTime {
            hour,
            minute,
            ..*self
        }
    }
}

fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Days since 1970-01-01 (proleptic Gregorian).
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = (yoe + era * 400 + i64::from(m <= 2)) as i32;
    (y, m, d)
}

// ---------------------------------------------------------------------------
// Words
// ---------------------------------------------------------------------------

/// Lowercase letters with French and other Latin accents removed.
fn fold(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    for c in word.chars() {
        match c {
            'à' | 'â' | 'ä' | 'á' | 'ã' => out.push('a'),
            'é' | 'è' | 'ê' | 'ë' => out.push('e'),
            'î' | 'ï' | 'í' | 'ì' => out.push('i'),
            'ô' | 'ö' | 'ó' | 'ò' | 'õ' => out.push('o'),
            'ù' | 'û' | 'ü' | 'ú' => out.push('u'),
            'ç' => out.push('c'),
            'ñ' => out.push('n'),
            'ÿ' => out.push('y'),
            'œ' => out.push_str("oe"),
            'æ' => out.push_str("ae"),
            c => out.extend(c.to_lowercase()),
        }
    }
    out
}

/// Words that carry no description of their own, in both languages.
const STOPWORDS: &[&str] = &[
    "the",
    "a",
    "an",
    "my",
    "your",
    "our",
    "this",
    "that",
    "these",
    "those",
    "it",
    "its",
    "them",
    "of",
    "with",
    "called",
    "named",
    "labeled",
    "labelled",
    "saying",
    "says",
    "which",
    "is",
    "are",
    "le",
    "la",
    "les",
    "l",
    "un",
    "une",
    "mon",
    "ma",
    "mes",
    "ton",
    "ta",
    "tes",
    "votre",
    "vos",
    "notre",
    "de",
    "du",
    "des",
    "d",
    "avec",
    "nomme",
    "nommee",
    "appele",
    "appelee",
    "qui",
    "est",
    "sont",
    "ce",
    "cet",
    "cette",
    "ces",
    "sur",
    "au",
    "aux",
    "in",
    "inside",
    "within",
    "dans",
    "current",
    "currently",
    "actuel",
    "actuelle",
];

fn is_stop(word: &str) -> bool {
    STOPWORDS.contains(&word)
}

/// The words of on-screen text, as description words are compared:
/// lowercase, numbers folded, accents folded, stopwords dropped.
fn text_words(text: &str) -> Vec<String> {
    fold_numbers(raw_words(text))
        .into_iter()
        .map(|w| fold(&w))
        .filter(|w| !is_stop(w))
        .collect()
}

/// Rewrites French elisions (`l'onglet`, `d'outils`) as separate words, so
/// `l'onglet` is `l onglet` and not `longlet`.
fn split_elisions(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    for (i, &c) in chars.iter().enumerate() {
        let is_quote = matches!(c, '\'' | '\u{2019}');
        let elided = is_quote
            && i >= 1
            && matches!(chars[i - 1], 'l' | 'L' | 'd' | 'D')
            && (i == 1 || !chars[i - 2].is_alphanumeric())
            && chars.get(i + 1).is_some_and(|n| n.is_alphabetic());
        out.push(if elided { ' ' } else { c });
    }
    out
}

/// The words of a command: [`normalize`] with elisions split and accents
/// folded.
fn command_words(text: &str) -> Vec<String> {
    normalize(&split_elisions(text))
        .into_iter()
        .map(|w| fold(&w))
        .collect()
}

/// Where `run` starts in `words`, said together.
fn find_run(words: &[String], run: &[String]) -> Option<usize> {
    if run.is_empty() || run.len() > words.len() {
        return None;
    }
    (0..=words.len() - run.len()).find(|&i| words[i..i + run.len()] == *run)
}

fn starts_with(words: &[String], phrase: &[&str]) -> bool {
    words.len() >= phrase.len() && words.iter().zip(phrase).all(|(w, p)| w == p)
}

fn ends_with(words: &[String], phrase: &[&str]) -> bool {
    words.len() >= phrase.len()
        && words[words.len() - phrase.len()..]
            .iter()
            .zip(phrase)
            .all(|(w, p)| w == p)
}

// ---------------------------------------------------------------------------
// Roles
// ---------------------------------------------------------------------------

/// What a role word names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Button,
    SearchField,
    PasswordField,
    Field,
    Sidebar,
    Row,
    Cell,
    Tab,
    Link,
    CheckBox,
    Switch,
    Radio,
    PopUp,
    List,
    Table,
    Toolbar,
    Image,
    Slider,
    Text,
    Heading,
    Window,
    Dialog,
    /// "paragraph": a block of text.
    Paragraph,
    /// "line": a row or a line of text.
    Line,
    // Kinds with no role of their own: an item of the list the window
    // shows most of ([`list_item`]).
    /// "message".
    Message,
    /// "email": a mailbox row.
    Email,
    /// "item", "entry".
    Item,
    /// "note".
    Note,
    /// "event".
    Event,
    /// "file".
    File,
}

/// True for a kind with no role of its own, found as an item of a list.
fn is_list_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Message | Kind::Email | Kind::Item | Kind::Note | Kind::Event | Kind::File
    )
}

/// Role phrases, as normalized words (accents folded, stopwords already
/// dropped, so `champ de recherche` is `champ recherche`). Longest first
/// where one is a prefix of another.
const ROLE_PHRASES: &[(&[&str], Kind)] = &[
    (&["search", "field"], Kind::SearchField),
    (&["search", "bar"], Kind::SearchField),
    (&["search", "box"], Kind::SearchField),
    (&["searchbox"], Kind::SearchField),
    (&["searchfield"], Kind::SearchField),
    (&["champ", "recherche"], Kind::SearchField),
    (&["barre", "recherche"], Kind::SearchField),
    (&["password", "field"], Kind::PasswordField),
    (&["password", "box"], Kind::PasswordField),
    (&["champ", "mot", "passe"], Kind::PasswordField),
    (&["champ", "motdepasse"], Kind::PasswordField),
    (&["text", "field"], Kind::Field),
    (&["text", "box"], Kind::Field),
    (&["text", "area"], Kind::Field),
    (&["textfield"], Kind::Field),
    (&["textbox"], Kind::Field),
    (&["input"], Kind::Field),
    (&["field"], Kind::Field),
    (&["zone", "texte"], Kind::Field),
    (&["zone", "saisie"], Kind::Field),
    (&["champ", "texte"], Kind::Field),
    (&["champ"], Kind::Field),
    (&["radio", "button"], Kind::Radio),
    (&["bouton", "radio"], Kind::Radio),
    (&["pop", "up", "button"], Kind::PopUp),
    (&["popup", "button"], Kind::PopUp),
    (&["pop", "up", "menu"], Kind::PopUp),
    (&["popup", "menu"], Kind::PopUp),
    (&["drop", "down", "menu"], Kind::PopUp),
    (&["dropdown", "menu"], Kind::PopUp),
    (&["dropdown"], Kind::PopUp),
    (&["popup"], Kind::PopUp),
    (&["menu", "deroulant"], Kind::PopUp),
    (&["liste", "deroulante"], Kind::PopUp),
    (&["menu"], Kind::PopUp),
    (&["button"], Kind::Button),
    (&["btn"], Kind::Button),
    (&["bouton"], Kind::Button),
    (&["side", "bar"], Kind::Sidebar),
    (&["sidebar"], Kind::Sidebar),
    (&["source", "list"], Kind::Sidebar),
    (&["barre", "laterale"], Kind::Sidebar),
    (&["row"], Kind::Row),
    (&["rows"], Kind::Row),
    (&["ligne"], Kind::Row),
    (&["cell"], Kind::Cell),
    (&["cellule"], Kind::Cell),
    (&["tab"], Kind::Tab),
    (&["onglet"], Kind::Tab),
    (&["hyperlink"], Kind::Link),
    (&["link"], Kind::Link),
    (&["lien"], Kind::Link),
    (&["check", "box"], Kind::CheckBox),
    (&["checkbox"], Kind::CheckBox),
    (&["tickbox"], Kind::CheckBox),
    (&["case", "cocher"], Kind::CheckBox),
    (&["switch"], Kind::Switch),
    (&["toggle"], Kind::Switch),
    (&["interrupteur"], Kind::Switch),
    (&["list"], Kind::List),
    (&["liste"], Kind::List),
    (&["table"], Kind::Table),
    (&["tableau"], Kind::Table),
    (&["grid"], Kind::Table),
    (&["tool", "bar"], Kind::Toolbar),
    (&["toolbar"], Kind::Toolbar),
    (&["barre", "outils"], Kind::Toolbar),
    (&["image"], Kind::Image),
    (&["icon"], Kind::Image),
    (&["icone"], Kind::Image),
    (&["slider"], Kind::Slider),
    (&["curseur"], Kind::Slider),
    (&["label"], Kind::Text),
    (&["static", "text"], Kind::Text),
    (&["heading"], Kind::Heading),
    (&["header"], Kind::Heading),
    (&["window"], Kind::Window),
    (&["fenetre"], Kind::Window),
    (&["dialog"], Kind::Dialog),
    (&["dialogue"], Kind::Dialog),
    (&["sheet"], Kind::Dialog),
    (&["paragraph"], Kind::Paragraph),
    (&["paragraphe"], Kind::Paragraph),
    (&["line"], Kind::Line),
    (&["message"], Kind::Message),
    (&["msg"], Kind::Message),
    (&["email"], Kind::Email),
    (&["e", "mail"], Kind::Email),
    (&["courriel"], Kind::Email),
    (&["item"], Kind::Item),
    (&["entry"], Kind::Item),
    (&["element"], Kind::Item),
    (&["note"], Kind::Note),
    (&["event"], Kind::Event),
    (&["evenement"], Kind::Event),
    (&["file"], Kind::File),
    (&["fichier"], Kind::File),
];

/// The role phrase starting at `words[i]`, longest first.
fn role_at(words: &[String], i: usize) -> Option<(Kind, usize)> {
    ROLE_PHRASES
        .iter()
        .filter(|(p, _)| starts_with(&words[i..], p))
        .max_by_key(|(p, _)| p.len())
        .map(|(p, k)| (*k, p.len()))
}

/// Description words split into role words and content words, each role
/// with the place it was said.
fn split_roles(words: &[String]) -> (Vec<(usize, Kind)>, Vec<String>) {
    let mut kinds = Vec::new();
    let mut content = Vec::new();
    let mut i = 0;
    while i < words.len() {
        if let Some((kind, len)) = role_at(words, i) {
            kinds.push((i, kind));
            i += len;
        } else {
            content.push(words[i].clone());
            i += 1;
        }
    }
    (kinds, content)
}

fn has_role_word(words: &[String]) -> bool {
    (0..words.len()).any(|i| role_at(words, i).is_some())
}

fn bare(role: &str) -> &str {
    role.strip_prefix("AX").unwrap_or(role)
}

fn role_is(node: &AxNode, roles: &[&str]) -> bool {
    let r = bare(&node.role);
    roles.iter().any(|x| r.eq_ignore_ascii_case(x))
}

fn subrole_is(node: &AxNode, subroles: &[&str]) -> bool {
    node.subrole
        .as_deref()
        .map(bare)
        .is_some_and(|s| subroles.iter().any(|x| s.eq_ignore_ascii_case(x)))
}

pub(crate) fn is_secure(node: &AxNode) -> bool {
    node.secure || role_is(node, &["SecureTextField"]) || subrole_is(node, &["SecureTextField"])
}

/// True when `node` is what `kind` names. `parent` is its parent's role.
fn kind_fits(kind: Kind, node: &AxNode, parent: &str, own: &[String]) -> bool {
    let has = |w: &str| own.iter().any(|o| o == w);
    match kind {
        Kind::Button => role_is(
            node,
            &["Button", "MenuButton", "PopUpButton", "DisclosureTriangle"],
        ),
        Kind::SearchField => {
            role_is(node, &["SearchField"])
                || subrole_is(node, &["SearchField"])
                || (role_is(node, &["TextField", "ComboBox"])
                    && own
                        .iter()
                        .any(|w| w.starts_with("search") || w.starts_with("recherch")))
        }
        Kind::PasswordField => is_secure(node),
        Kind::Field => {
            is_secure(node)
                || role_is(
                    node,
                    &[
                        "TextField",
                        "TextArea",
                        "SearchField",
                        "ComboBox",
                        "SecureTextField",
                    ],
                )
        }
        Kind::Sidebar => {
            role_is(
                node,
                &[
                    "Outline",
                    "List",
                    "Table",
                    "ScrollArea",
                    "Group",
                    "SplitGroup",
                ],
            ) && (subrole_is(node, &["SourceList", "Sidebar"])
                || has("sidebar")
                || (has("barre") && has("laterale"))
                || node
                    .identifier
                    .as_deref()
                    .is_some_and(|i| i.to_lowercase().contains("sidebar")))
        }
        Kind::Row => role_is(node, &["Row", "OutlineRow"]),
        Kind::Cell => role_is(node, &["Cell"]),
        Kind::Tab => {
            role_is(node, &["Tab"])
                || subrole_is(node, &["TabButton"])
                || (role_is(node, &["RadioButton", "Button"])
                    && bare(parent).eq_ignore_ascii_case("TabGroup"))
        }
        Kind::Link => role_is(node, &["Link"]),
        Kind::CheckBox => role_is(node, &["CheckBox"]),
        Kind::Switch => {
            role_is(node, &["Switch", "Toggle"]) || subrole_is(node, &["Switch", "Toggle"])
        }
        Kind::Radio => role_is(node, &["RadioButton"]),
        Kind::PopUp => role_is(node, &["PopUpButton", "MenuButton", "ComboBox"]),
        Kind::List => role_is(node, &["List", "Outline", "Table"]),
        Kind::Table => role_is(node, &["Table", "Outline", "Grid"]),
        Kind::Toolbar => role_is(node, &["Toolbar"]),
        Kind::Image => role_is(node, &["Image"]),
        Kind::Slider => role_is(node, &["Slider"]),
        Kind::Text => role_is(node, &["StaticText"]),
        Kind::Heading => role_is(node, &["Heading"]),
        Kind::Window => role_is(node, &["Window"]),
        Kind::Dialog => {
            role_is(node, &["Sheet", "Dialog"]) || subrole_is(node, &["Dialog", "SystemDialog"])
        }
        Kind::Paragraph => role_is(node, &["StaticText", "TextArea"]),
        Kind::Line => role_is(node, &["Row", "OutlineRow", "StaticText"]),
        k if is_list_kind(k) => role_is(node, &item_roles(k)),
        _ => false,
    }
}

/// The roles an item of a list of `kind` may have.
fn item_roles(kind: Kind) -> Vec<&'static str> {
    let mut roles = vec!["Row", "OutlineRow", "Cell", "Group", "Article", "ListItem"];
    match kind {
        Kind::Event => roles.extend(["Button", "StaticText"]),
        Kind::File => roles.extend(["Image", "Button"]),
        Kind::Message | Kind::Note | Kind::Item => roles.extend(["StaticText", "Link"]),
        _ => {}
    }
    roles
}

/// A word for an element with no label of its own.
fn role_label(node: &AxNode) -> &'static str {
    if is_secure(node) {
        return "password field";
    }
    let sidebar_id = node
        .identifier
        .as_deref()
        .is_some_and(|i| i.to_lowercase().contains("sidebar"));
    if subrole_is(node, &["SourceList", "Sidebar"]) || sidebar_id {
        return "sidebar";
    }
    match bare(&node.role) {
        "Button" | "MenuButton" | "PopUpButton" => "button",
        "TextField" | "TextArea" | "ComboBox" | "SearchField" => "field",
        "Row" | "OutlineRow" => "row",
        "Cell" => "cell",
        "Link" => "link",
        "CheckBox" => "checkbox",
        "RadioButton" => "radio button",
        "Image" => "image",
        "Toolbar" => "toolbar",
        "Outline" | "List" | "Table" => "list",
        "Slider" => "slider",
        "Window" => "window",
        _ => "element",
    }
}

/// Roles that are part of a menu: never shown.
fn is_menu(node: &AxNode) -> bool {
    role_is(node, &["MenuBar", "MenuBarItem", "Menu", "MenuItem"])
        || subrole_is(node, &["MenuExtra", "MenuBar"])
}

/// A sheet, dialog or popover: drawn in front of the window it belongs to.
fn is_modal(node: &AxNode) -> bool {
    role_is(node, &["Sheet", "Dialog", "Popover"]) || subrole_is(node, &["Dialog", "SystemDialog"])
}

/// Roles that only decorate an element around them.
fn is_decoration(node: &AxNode) -> bool {
    role_is(node, &["StaticText", "Image", "Unknown"])
}

/// Roles that only hold others.
fn is_container(node: &AxNode) -> bool {
    role_is(
        node,
        &[
            "Group",
            "ScrollArea",
            "SplitGroup",
            "Window",
            "Application",
            "Sheet",
            "Toolbar",
            "LayoutArea",
            "WebArea",
        ],
    )
}

// ---------------------------------------------------------------------------
// Parsing a command
// ---------------------------------------------------------------------------

/// Command openings that always mean "locate", with the gesture.
const OPENINGS: &[(&[&str], Gesture)] = &[
    (&["draw", "circle", "around"], Gesture::Circle),
    (&["draw", "a", "circle", "around"], Gesture::Circle),
    (&["draw", "a", "loop", "around"], Gesture::Circle),
    (&["draw", "a", "ring", "around"], Gesture::Circle),
    (&["draw", "a", "box", "around"], Gesture::Circle),
    (&["draw", "around"], Gesture::Circle),
    (&["put", "a", "circle", "around"], Gesture::Circle),
    (&["circle", "around"], Gesture::Circle),
    (&["circle"], Gesture::Circle),
    (&["encircle"], Gesture::Circle),
    (&["outline"], Gesture::Circle),
    (&["highlight"], Gesture::Highlight),
    (&["underline"], Gesture::Highlight),
    (&["mark"], Gesture::Highlight),
    (&["point", "me", "to"], Gesture::Point),
    (&["point", "at"], Gesture::Point),
    (&["point", "to"], Gesture::Point),
    (&["point", "out"], Gesture::Point),
    (&["show", "me", "where"], Gesture::Show),
    (&["show", "where"], Gesture::Show),
    (&["tell", "me", "where"], Gesture::Show),
    (&["where", "is"], Gesture::Show),
    (&["where", "are"], Gesture::Show),
    (&["wheres"], Gesture::Show),
    (&["entoure"], Gesture::Circle),
    (&["entourez"], Gesture::Circle),
    (&["encercle"], Gesture::Circle),
    (&["encerclez"], Gesture::Circle),
    (&["dessine", "un", "cercle", "autour"], Gesture::Circle),
    (&["dessine", "autour"], Gesture::Circle),
    (&["fais", "un", "cercle", "autour"], Gesture::Circle),
    (&["surligne"], Gesture::Highlight),
    (&["surlignez"], Gesture::Highlight),
    (&["mets", "en", "evidence"], Gesture::Highlight),
    (&["mettez", "en", "evidence"], Gesture::Highlight),
    (&["pointe", "sur"], Gesture::Point),
    (&["pointe", "vers"], Gesture::Point),
    (&["pointe"], Gesture::Point),
    (&["montremoi", "ou"], Gesture::Show),
    (&["montre", "moi", "ou"], Gesture::Show),
    (&["montrezmoi", "ou"], Gesture::Show),
    (&["montrez", "moi", "ou"], Gesture::Show),
    (&["ou", "est"], Gesture::Show),
    (&["ou", "sont"], Gesture::Show),
    (&["ou", "se", "trouve"], Gesture::Show),
    (&["ou", "se", "trouvent"], Gesture::Show),
];

/// Openings that mean "locate" only when the rest names a kind of element
/// or the next event: `show me the send button` is a locate, `show me my
/// notes` is not.
const SOFT_OPENINGS: &[&[&str]] = &[
    &["show", "me"],
    &["montremoi"],
    &["montre", "moi"],
    &["montrezmoi"],
    &["montrez", "moi"],
];

/// Words that end the first opening without being a locate: `circle back`.
const NOT_AFTER_CIRCLE: &[&str] = &["back", "round", "up"];

/// What a drawing request asks to draw, from its opening ("make a box
/// around", "add an arrow to", "put a circle on").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// A loop: "circle", "loop", "ring", "outline", "cercle".
    Circle,
    /// A box: "box", "rectangle", "square", "frame", "cadre".
    Box,
    /// An arrow: "arrow", "flèche".
    Arrow,
    /// "highlight", "marker".
    Highlight,
}

/// Polite or filler words before a command: "please", "can you", "could
/// you", "I want you to", "peux-tu".
const POLITE: &[&[&str]] = &[
    &["please"],
    &["pls"],
    &["plz"],
    &["kindly"],
    &["hey"],
    &["ok"],
    &["okay"],
    &["just"],
    &["now"],
    &["can", "you"],
    &["could", "you"],
    &["would", "you"],
    &["will", "you"],
    &["can", "u"],
    &["i", "want", "you", "to"],
    &["i", "need", "you", "to"],
    &["i", "would", "like", "you", "to"],
    &["id", "like", "you", "to"],
    &["go", "ahead", "and"],
    &["peux", "tu"],
    &["tu", "peux"],
    &["pouvez", "vous"],
    &["vous", "pouvez"],
    &["peuxtu"],
    &["pouvezvous"],
    &["stp"],
    &["svp"],
];

/// `words` without the polite words before the command.
pub fn strip_polite(mut words: &[String]) -> &[String] {
    while let Some(p) = POLITE
        .iter()
        .filter(|p| words.len() > p.len() && starts_with(words, p))
        .max_by_key(|p| p.len())
    {
        words = &words[p.len()..];
    }
    words
}

/// Verbs that make a mark: "make", "draw", "put", "add", "fais", "mets".
const MAKE_VERBS: &[&str] = &[
    "make", "draw", "put", "add", "place", "create", "give", "stick", "do", "fais", "faites",
    "dessine", "dessinez", "mets", "mettez", "ajoute", "ajoutez", "trace", "tracez",
];

/// Articles between the verb and the mark.
const MARK_ARTICLES: &[&str] = &["a", "an", "the", "1", "some", "un", "une", "le", "la"];

/// The marks, by their nouns.
const MARK_NOUNS: &[(&str, Mark)] = &[
    ("circle", Mark::Circle),
    ("circles", Mark::Circle),
    ("loop", Mark::Circle),
    ("ring", Mark::Circle),
    ("outline", Mark::Circle),
    ("oval", Mark::Circle),
    ("cercle", Mark::Circle),
    ("boucle", Mark::Circle),
    ("box", Mark::Box),
    ("boxes", Mark::Box),
    ("rectangle", Mark::Box),
    ("square", Mark::Box),
    ("frame", Mark::Box),
    ("border", Mark::Box),
    ("cadre", Mark::Box),
    ("carre", Mark::Box),
    ("arrow", Mark::Arrow),
    ("arrows", Mark::Arrow),
    ("fleche", Mark::Arrow),
    ("highlight", Mark::Highlight),
    ("marker", Mark::Highlight),
];

/// Words between the mark and what it goes round: "around", "on", "at",
/// "to", "next to", "autour de".
const MARK_PREPS: &[&str] = &[
    "around", "round", "on", "at", "to", "over", "onto", "near", "by", "about", "for", "toward",
    "towards", "beside", "next", "autour", "sur", "vers", "a", "pres", "de", "du", "of",
    "pointing", "point",
];

fn mark_of(word: &str) -> Option<Mark> {
    MARK_NOUNS.iter().find(|(n, _)| *n == word).map(|(_, m)| *m)
}

/// The mark an opening asks for and how many words it takes: "make a
/// circle around", "draw a box on", "add an arrow to", "circle around",
/// "arrow at". A mark noun alone needs a word after it ("circle around");
/// after a verb the words after it are optional.
fn mark_opening(words: &[String]) -> Option<(Mark, usize)> {
    let mut i = 0;
    let verb = words
        .first()
        .is_some_and(|w| MAKE_VERBS.contains(&w.as_str()));
    if verb {
        i += 1;
        while words
            .get(i)
            .is_some_and(|w| MARK_ARTICLES.contains(&w.as_str()))
            && i < 3
        {
            i += 1;
        }
    }
    let mark = mark_of(words.get(i)?)?;
    i += 1;
    let before = i;
    while words
        .get(i)
        .is_some_and(|w| MARK_PREPS.contains(&w.as_str()))
        && i < before + 2
    {
        i += 1;
    }
    if !verb && i == before {
        return None;
    }
    Some((mark, i))
}

/// A drawing request's mark and the words after its opening (polite words
/// before it skipped): "please make a box around the send button" is
/// `(Box, ["send", "button"])` with the articles kept for the caller.
/// `None` when the text opens with no mark.
pub fn mark_request(text: &str) -> Option<(Mark, Vec<String>)> {
    let words = command_words(text);
    let words = strip_polite(&words);
    let (mark, n) = mark_opening(words)?;
    Some((mark, words[n..].to_vec()))
}

/// Trailing words that say nothing about the element.
const TRAILING: &[&[&str]] = &[
    &["on", "the", "screen"],
    &["on", "my", "screen"],
    &["on", "screen"],
    &["for", "me"],
    &["please"],
    &["is"],
    &["are"],
    &["a", "l", "ecran"],
    &["sur", "l", "ecran"],
    &["sur", "mon", "ecran"],
    &["stp"],
    &["svp"],
    &["sil", "te", "plait"],
    &["sil", "vous", "plait"],
];

/// Leading words after an opening that say nothing (`autour de`, `où est`).
const LEADING: &[&[&str]] = &[
    &["autour"],
    &["est"],
    &["sont"],
    &["se", "trouve"],
    &["se", "trouvent"],
];

/// Words that introduce an app.
const APP_MARKERS: &[&str] = &["in", "inside", "within", "dans"];

/// Words after an app name that are not part of it.
const APP_TRAILING: &[&str] = &["app", "application", "window", "fenetre"];

/// Words naming an event, for "next meeting".
const EVENT_WORDS: &[&str] = &[
    "meeting",
    "meetings",
    "event",
    "events",
    "appointment",
    "call",
    "calendar",
    "reunion",
    "rendezvous",
    "rdv",
    "evenement",
    "rencontre",
    "appel",
    "agenda",
    "calendrier",
];

fn is_event_description(words: &[String]) -> bool {
    let content: Vec<&String> = words.iter().filter(|w| !is_stop(w)).collect();
    !content.is_empty()
        && content.iter().all(|w| EVENT_WORDS.contains(&w.as_str()))
        && content
            .iter()
            .any(|w| !matches!(w.as_str(), "calendar" | "agenda" | "calendrier"))
}

/// An ordinal word: the ordinal it names.
fn ordinal_of(word: &str) -> Option<Ordinal> {
    const NTH: &[(&[&str], usize)] = &[
        (&["first", "1st", "premier", "premiere", "1er", "1re"], 1),
        (&["second", "2nd", "deuxieme", "seconde", "2e"], 2),
        (&["third", "3rd", "troisieme", "3e"], 3),
        (&["fourth", "4th", "quatrieme", "4e"], 4),
        (&["fifth", "5th", "cinquieme", "5e"], 5),
        (&["sixth", "6th", "sixieme", "6e"], 6),
        (&["seventh", "7th", "septieme", "7e"], 7),
        (&["eighth", "8th", "huitieme", "8e"], 8),
        (&["ninth", "9th", "neuvieme", "9e"], 9),
        (&["tenth", "10th", "dixieme", "10e"], 10),
    ];
    match word {
        "last" | "dernier" | "derniere" | "bottom" => return Some(Ordinal::Last),
        "latest" | "newest" => return Some(Ordinal::Latest),
        "top" | "oldest" | "earliest" => return Some(Ordinal::Nth(1)),
        "next" | "upcoming" | "prochain" | "prochaine" => return Some(Ordinal::Next),
        _ => {}
    }
    NTH.iter()
        .find(|(ws, _)| ws.contains(&word))
        .map(|(_, n)| Ordinal::Nth(*n))
}

/// Reads a locate command: "draw around the send button", "circle the
/// search field", "highlight the sidebar", "point at the third row", "show
/// me where the save button is", "where is the search field", "draw around
/// my next meeting in my calendar"; in French "entoure le bouton envoyer",
/// "montre-moi où est le champ de recherche", "où est la barre latérale",
/// "pointe sur la troisième ligne", "entoure ma prochaine réunion dans
/// calendrier".
///
/// `show me …` and `montre-moi …` without `where`/`où` count only when the
/// rest names a kind of element (`button`, `field`, `sidebar`, `row`, ...)
/// or the next event, so `show me my notes` stays a normal command. `open
/// …` is never a locate. `None` when the text is not a locate command or
/// describes nothing.
pub fn parse_locate(text: &str) -> Option<LocateRequest> {
    let words = command_words(text);
    let words = strip_polite(&words);
    let (gesture, rest, soft) = opening(words)?;
    let mut rest: Vec<String> = rest.to_vec();
    // "most recent", "plus récent": one ordinal.
    let mut i = 0;
    while i + 1 < rest.len() {
        if matches!(rest[i].as_str(), "most" | "plus")
            && matches!(rest[i + 1].as_str(), "recent" | "recente" | "recents")
        {
            rest.splice(i..i + 2, ["latest".to_owned()]);
        }
        i += 1;
    }
    loop {
        let before = rest.len();
        if let Some(p) = TRAILING.iter().find(|p| ends_with(&rest, p)) {
            rest.truncate(rest.len() - p.len());
        }
        if let Some(p) = LEADING.iter().find(|p| starts_with(&rest, p)) {
            rest.drain(..p.len());
        }
        if rest.len() == before {
            break;
        }
    }

    // The app part: the last "in …" whose tail names no kind of element.
    let mut app = None;
    if let Some(at) = rest.iter().rposition(|w| APP_MARKERS.contains(&w.as_str())) {
        let mut tail: Vec<String> = rest[at + 1..]
            .iter()
            .filter(|w| !is_stop(w))
            .cloned()
            .collect();
        while tail
            .last()
            .is_some_and(|w| APP_TRAILING.contains(&w.as_str()))
        {
            tail.pop();
        }
        if at > 0 && !tail.is_empty() && !has_role_word(&tail) {
            app = Some(tail.join(" "));
            rest.truncate(at);
        }
    }

    let spoken: Vec<String> = rest.into_iter().filter(|w| !is_stop(w)).collect();
    let mut words = spoken.clone();
    let mut ordinal = None;
    if let Some(i) = words.iter().position(|w| ordinal_of(w).is_some()) {
        ordinal = ordinal_of(&words[i]);
        words.remove(i);
    } else if let Some(i) = (0..words.len().saturating_sub(1)).find(|&i| {
        role_at(&words, i).is_some_and(|(_, len)| {
            words
                .get(i + len)
                .is_some_and(|n| n.parse::<usize>().is_ok_and(|n| n >= 1))
        })
    }) {
        // "row 3", "ligne 3".
        let len = role_at(&words, i).map_or(1, |(_, len)| len);
        ordinal = words[i + len].parse().ok().map(Ordinal::Nth);
        words.remove(i + len);
    }
    if words.is_empty() {
        return None;
    }
    let request = LocateRequest {
        gesture,
        words,
        app,
        ordinal,
        spoken,
    };
    // A soft opening ("show me …") needs a kind of element; a list item
    // ("message", "note") only with an ordinal ("show me my notes" stays a
    // command).
    let (kinds, _) = split_roles(&request.words);
    let names_kind = kinds
        .iter()
        .any(|(_, k)| !is_list_kind(*k) || request.ordinal.is_some());
    if soft && !names_kind && !request.is_next_event() {
        return None;
    }
    Some(request)
}

/// Words that make a request an explicit drawing or "where" request: with
/// one of them a locate or drawing request is taken even when a routine
/// matches the words too.
pub const EXPLICIT_WORDS: &[&str] = &[
    "circle",
    "encircle",
    "draw",
    "box",
    "rectangle",
    "square",
    "loop",
    "ring",
    "arrow",
    "highlight",
    "underline",
    "outline",
    "point",
    "where",
    "wheres",
    "entoure",
    "entourez",
    "encercle",
    "encerclez",
    "dessine",
    "cercle",
    "fleche",
    "surligne",
    "surlignez",
    "evidence",
    "pointe",
    "ou",
    "cadre",
];

/// True when `text` holds one of the [`EXPLICIT_WORDS`] (as a whole word,
/// accents folded).
pub fn explicit_form(text: &str) -> bool {
    command_words(text)
        .iter()
        .any(|w| EXPLICIT_WORDS.contains(&w.as_str()))
}

/// True when `text` opens softly ("show me …", "montre-moi …") with no
/// "where": a locate request only when no command fits better.
pub fn soft_opening(text: &str) -> bool {
    let words = command_words(text);
    opening(strip_polite(&words)).is_some_and(|(_, _, soft)| soft)
}

/// True when the description names a part of an app's view that a command
/// shows or hides ("the sidebar", "the folders", "the toolbar", "the week
/// view", "the status bar", "the preview"): "show me the sidebar" is that
/// command, not a request to draw round it.
pub fn names_view(request: &LocateRequest) -> bool {
    const VIEW: &[&str] = &[
        "sidebar",
        "sidebars",
        "toolbar",
        "toolbars",
        "folders",
        "view",
        "views",
        "preview",
        "previews",
        "inspector",
        "tabbar",
        "statusbar",
        "pathbar",
        "ruler",
        "rulers",
        "minimap",
        "outline",
        "panel",
        "pane",
        "palette",
        "barre",
        "dossiers",
        "vue",
    ];
    const BARS: &[&str] = &[
        "tab",
        "status",
        "path",
        "bookmarks",
        "favorites",
        "favourites",
        "formatting",
        "menu",
        "side",
        "tool",
        "title",
    ];
    let w = &request.words;
    w.iter().any(|x| VIEW.contains(&x.as_str()))
        || w.windows(2)
            .any(|p| p[1] == "bar" && BARS.contains(&p[0].as_str()))
}

/// The opening of a locate command: its gesture, the words after it, and
/// whether it is a soft opening.
fn opening(words: &[String]) -> Option<(Gesture, &[String], bool)> {
    let hard = OPENINGS
        .iter()
        .filter(|(p, _)| starts_with(words, p))
        .max_by_key(|(p, _)| p.len())
        .map(|(p, g)| (*g, p.len(), p[0]));
    // "make a circle around", "add an arrow to": the longer opening wins.
    let marked = mark_opening(words).map(|(m, n)| {
        let g = match m {
            Mark::Circle | Mark::Box => Gesture::Circle,
            Mark::Arrow => Gesture::Point,
            Mark::Highlight => Gesture::Highlight,
        };
        (g, n, "")
    });
    let hard = match (hard, marked) {
        (Some(h), Some(m)) if m.1 > h.1 => Some(m),
        (None, m) => m,
        (h, _) => h,
    };
    if let Some((gesture, n, first)) = hard {
        let rest = &words[n..];
        if n == 1
            && first == "circle"
            && rest
                .first()
                .is_some_and(|w| NOT_AFTER_CIRCLE.contains(&w.as_str()))
        {
            return None;
        }
        // "mark all as read", "mark this as done": an app's command.
        if n == 1
            && first == "mark"
            && (rest.iter().any(|w| w == "as")
                || rest
                    .first()
                    .is_some_and(|w| matches!(w.as_str(), "all" | "everything" | "it" | "them")))
        {
            return None;
        }
        return Some((gesture, rest, false));
    }
    let soft = SOFT_OPENINGS
        .iter()
        .filter(|p| starts_with(words, p))
        .max_by_key(|p| p.len())?;
    Some((Gesture::Show, &words[soft.len()..], true))
}

// ---------------------------------------------------------------------------
// Finding an element
// ---------------------------------------------------------------------------

/// One element of the snapshot, as the search sees it.
struct Cand<'a> {
    path: Vec<usize>,
    node: &'a AxNode,
    parent_role: String,
    /// Its own words (title, description, value unless secure, identifier,
    /// and the text of a row or cell with no label of its own). A secure
    /// field has its title only.
    own: Vec<String>,
    /// The words of its label ([`display_label`]).
    label_words: Vec<String>,
    /// The words of its labelled ancestors inside the window.
    context: Vec<String>,
    /// True for the window (or root) the search runs in.
    is_scope: bool,
    /// True inside an open sheet, dialog or popover (or for one).
    modal: bool,
}

/// No frames: [`find`] ranks without positions.
struct NoFrames;

impl FrameReader for NoFrames {
    fn frame(
        &self,
        _: &FrameTarget<'_>,
    ) -> Result<Option<reflex_ax::Frame>, reflex_ax::FrameError> {
        Ok(None)
    }
}

/// Finds the element `request` describes in `tree`, without positions:
/// ordinals count in document order. See [`find_with_frames`].
pub fn find(tree: &AxTree, request: &LocateRequest, now: CivilTime) -> LocateOutcome {
    find_with_frames(tree, request, now, &NoFrames)
}

/// Finds the element `request` describes in the front window of `tree`.
///
/// - The search runs in the app's front window: the first `Window` child
///   of the root that holds focus, else the first `Window` child, else the
///   whole tree. Nothing in a menu bar or a menu is ever returned.
/// - The next event ([`LocateRequest::is_next_event`]) goes to
///   [`next_event`].
/// - Role words (`button`, `search field`, `sidebar`, `row`, `tab`, ...)
///   must fit the element's role. Every other word must be found in the
///   element's own text (title, description, value unless secure,
///   identifier) or, for at most all but one word, in a labelled ancestor
///   (`the search field in the sidebar`). Words match exactly, by plural,
///   by prefix (3 letters or more) or within a small edit distance.
/// - Rank: the label is exactly the words > every word in the element's
///   own text > some words in an ancestor > role only; fewer fuzzy words
///   first. Among nested matches the smaller element wins, except that a
///   control wins over the text or image inside it. Zero-size elements are
///   dropped when `frames` knows them.
/// - An ordinal picks among the best matches in reading order: by
///   position (top to bottom, then left to right) when every frame is
///   known, else document order; within one parent's children when they
///   share one, or when one parent holds most of them.
/// - A tie goes to the element in an open sheet, dialog or popover over
///   one behind it, then to a control over plain text or an image.
/// - Without a single best, [`LocateOutcome::Ambiguous`] lists up to
///   [`MAX_CANDIDATES`] labels.
///
/// Frames are read here only to rank, and dropped: none is returned.
pub fn find_with_frames(
    tree: &AxTree,
    request: &LocateRequest,
    now: CivilTime,
    frames: &dyn FrameReader,
) -> LocateOutcome {
    find_choices(tree, request, now, frames).0
}

/// [`find_with_frames`], with the paths of the candidates of
/// [`LocateOutcome::Ambiguous`], in the order of its labels (empty for the
/// other outcomes): so an answer to "Which one?" names one exactly.
pub fn find_choices(
    tree: &AxTree,
    request: &LocateRequest,
    now: CivilTime,
    frames: &dyn FrameReader,
) -> (LocateOutcome, Vec<Vec<usize>>) {
    find_inner(tree, request, now, frames)
}

/// The label [`find`] gives the element at `path`, or `None` when there is
/// none there (or it is in a menu).
pub fn label_at(tree: &AxTree, path: &[usize]) -> Option<String> {
    let mut node = &tree.root;
    if is_menu(node) {
        return None;
    }
    for &i in path {
        node = node.children.get(i)?;
        if is_menu(node) {
            return None;
        }
    }
    Some(display_label(node))
}

fn find_inner(
    tree: &AxTree,
    request: &LocateRequest,
    now: CivilTime,
    frames: &dyn FrameReader,
) -> (LocateOutcome, Vec<Vec<usize>>) {
    if request.is_next_event() {
        let outcome = match next_event(tree, now) {
            Some(path) => {
                let label = tree
                    .root
                    .at_path(&path)
                    .map(event_label)
                    .unwrap_or_default();
                LocateOutcome::Found { path, label }
            }
            None => LocateOutcome::NotFound,
        };
        return (outcome, Vec::new());
    }
    let cands = candidates(tree);
    let mut reads = 0usize;
    let mut frame_of = |path: &[usize]| -> Option<reflex_ax::Frame> {
        if reads >= MAX_FRAME_READS {
            return None;
        }
        reads += 1;
        frames
            .frame(&FrameTarget::Path { tree, path })
            .ok()
            .flatten()
    };

    // A label that only looks like an ordinal ("First name").
    if request.ordinal.is_some() && request.spoken != request.words {
        let (kinds, content) = split_roles(&request.spoken);
        let exact: Vec<&Cand> = cands
            .iter()
            .filter(|c| {
                !c.is_scope
                    && !c.label_words.is_empty()
                    && same_set(&c.label_words, &content)
                    && kinds
                        .iter()
                        .all(|(_, k)| kind_fits(*k, c.node, &c.parent_role, &c.own))
            })
            .collect();
        if exact.len() == 1 {
            return (found(exact[0]), Vec::new());
        }
    }

    let (kinds, content) = split_roles(&request.words);
    // "my latest message", "the first note": an item of the list the
    // window shows most of.
    if let Some(kind) = kinds.iter().map(|(_, k)| *k).find(|k| is_list_kind(*k)) {
        if kinds.iter().all(|(_, k)| is_list_kind(*k)) {
            if let Some(out) = list_item(&cands, kind, &content, request.ordinal, &mut frame_of) {
                return out;
            }
        }
    }
    for (kinds, content) in attempts(&kinds, &content, &request.words) {
        let mut scored: Vec<(usize, (u8, i32))> = cands
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.is_scope || kinds.contains(&Kind::Window))
            .filter(|(_, c)| {
                kinds
                    .iter()
                    .all(|k| kind_fits(*k, c.node, &c.parent_role, &c.own))
            })
            .filter_map(|(i, c)| score(c, &content, !kinds.is_empty()).map(|s| (i, s)))
            .collect();
        // Zero-size elements are not on screen.
        scored.retain(|(i, _)| frame_of(&cands[*i].path).is_none_or(|f| f.w > 0.0 && f.h > 0.0));
        if scored.is_empty() {
            continue;
        }
        return match request.ordinal {
            Some(Ordinal::Nth(_)) | Some(Ordinal::Last) | Some(Ordinal::Latest) => {
                let top = scored.iter().map(|(_, s)| s.0).max().unwrap_or(0);
                let set: Vec<usize> = scored
                    .iter()
                    .filter(|(_, s)| s.0 == top)
                    .map(|(i, _)| *i)
                    .collect();
                let set = prune_nested(&cands, set);
                (
                    pick_ordinal(&cands, set, request.ordinal, &mut frame_of),
                    Vec::new(),
                )
            }
            _ => {
                let best = scored.iter().map(|(_, s)| *s).max().unwrap_or((0, 0));
                let set: Vec<usize> = scored
                    .iter()
                    .filter(|(_, s)| *s == best)
                    .map(|(i, _)| *i)
                    .collect();
                let set = prefer_in_front(&cands, prune_nested(&cands, set));
                if set.len() == 1 {
                    (found(&cands[set[0]]), Vec::new())
                } else {
                    let paths = set
                        .iter()
                        .take(MAX_CANDIDATES)
                        .map(|&i| cands[i].path.clone())
                        .collect();
                    (ambiguous(&cands, &set), paths)
                }
            }
        };
    }
    // No element has every word: the best that has most of them, when it
    // stands out; else the plausible ones to choose from.
    partial(&cands, &request.words, &mut frame_of)
}

/// The least share of the said words (role words count double) an element
/// must have when none has them all.
pub const PARTIAL_THRESHOLD: f64 = 0.5;

/// How far the best partial match must be ahead of the next one to be taken
/// without asking.
pub const PARTIAL_MARGIN: f64 = 0.15;

/// Partial scoring, for a word misheard or not shown: each element scores
/// the share of the said words it has (its own words count 1, a labelled
/// ancestor's ½, a role word that fits 2 of 2), and needs at least one of
/// its own. The best is taken when it clears [`PARTIAL_THRESHOLD`] and is
/// [`PARTIAL_MARGIN`] ahead of the next; else up to [`MAX_CANDIDATES`]
/// that clear it are offered; else nothing.
fn partial(
    cands: &[Cand],
    words: &[String],
    frame_of: &mut dyn FnMut(&[usize]) -> Option<Frame>,
) -> (LocateOutcome, Vec<Vec<usize>>) {
    let (kinds, content) = split_roles(words);
    if content.is_empty() {
        return (LocateOutcome::NotFound, Vec::new());
    }
    let kinds: Vec<Kind> = kinds.into_iter().map(|(_, k)| k).collect();
    let total = content.len() as f64 + 2.0 * kinds.len() as f64;
    let mut score = vec![0.0f64; cands.len()];
    let mut set = Vec::new();
    for (i, c) in cands.iter().enumerate() {
        if c.is_scope {
            continue;
        }
        let mut own = 0usize;
        let mut got = 0.0;
        for w in &content {
            if c.own.iter().any(|o| o == w || similar(w, o)) {
                own += 1;
                got += 1.0;
            } else if c.context.iter().any(|o| o == w || similar(w, o)) {
                got += 0.5;
            }
        }
        if own == 0 {
            continue;
        }
        got += 2.0
            * kinds
                .iter()
                .filter(|k| kind_fits(**k, c.node, &c.parent_role, &c.own))
                .count() as f64;
        score[i] = got / total;
        if score[i] >= PARTIAL_THRESHOLD {
            set.push(i);
        }
    }
    set.retain(|&i| frame_of(&cands[i].path).is_none_or(|f| f.w > 0.0 && f.h > 0.0));
    // A container that scores no better than an element inside it gives
    // way to it.
    let set: Vec<usize> = set
        .iter()
        .copied()
        .filter(|&a| {
            !set.iter().any(|&d| {
                d != a && cands[d].path.starts_with(&cands[a].path) && score[d] >= score[a]
            })
        })
        .collect();
    let mut set = prefer_in_front(cands, set);
    set.sort_by(|a, b| score[*b].total_cmp(&score[*a]).then(a.cmp(b)));
    match set.as_slice() {
        [] => (LocateOutcome::NotFound, Vec::new()),
        [one] => (found(&cands[*one]), Vec::new()),
        [best, next, ..] if score[*best] - score[*next] >= PARTIAL_MARGIN => {
            (found(&cands[*best]), Vec::new())
        }
        _ => {
            set.truncate(MAX_CANDIDATES);
            let paths = set.iter().map(|&i| cands[i].path.clone()).collect();
            (ambiguous(cands, &set), paths)
        }
    }
}

/// The most texts read inside one list item, and how deep.
const ITEM_TEXTS: usize = 12;
const ITEM_DEPTH: usize = 16;

/// The words shown inside an element, however deep (a message in a web
/// view is groups in groups): its own words and those of its text
/// descendants, never a secure one's.
fn deep_words(node: &AxNode) -> Vec<String> {
    let mut out = own_words(node);
    for t in deep_texts(node) {
        out.extend(text_words(&t));
    }
    out
}

/// The texts inside an element, at most [`ITEM_TEXTS`], [`ITEM_DEPTH`]
/// levels deep.
fn deep_texts(node: &AxNode) -> Vec<String> {
    fn go(n: &AxNode, depth: usize, out: &mut Vec<String>) {
        if depth > ITEM_DEPTH || out.len() >= ITEM_TEXTS || is_secure(n) || is_menu(n) {
            return;
        }
        if role_is(
            n,
            &["StaticText", "Heading", "Link", "TextField", "TextArea"],
        ) {
            for t in [&n.title, &n.value, &n.description].into_iter().flatten() {
                if !t.trim().is_empty() && out.len() < ITEM_TEXTS {
                    out.push(t.trim().to_owned());
                }
            }
        }
        for c in &n.children {
            go(c, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    for c in &node.children {
        go(c, 1, &mut out);
    }
    out
}

/// The label of a list item: its own label, else the first texts inside.
fn item_label(node: &AxNode) -> String {
    let label = own_label(node).unwrap_or_else(|| {
        let texts = deep_texts(node);
        if texts.is_empty() {
            role_label(node).to_owned()
        } else {
            texts.into_iter().take(3).collect::<Vec<_>>().join(" ")
        }
    });
    clip(&label)
}

/// The item of the list the front window shows most of ("my latest
/// message", "the first note", "the last email"): the repeated-sibling
/// heuristic for kinds with no role of their own.
///
/// 1. Scroll areas of the window, largest first (by frame when every one
///    is known, else by the words they hold), then the window itself.
/// 2. In the first that has one, the dominant group: children of one
///    parent with the same role (a row, a group, an article, ...) that
///    show text, two or more, of similar width when frames are known; the
///    group showing the most words wins. An email list prefers rows.
/// 3. Its items in reading order (top to bottom when frames are known,
///    only those in view of the scroll area), else document order.
/// 4. Description words narrow the items (words found in no item at all are
///    left out: a misheard word must not sink the match); then the ordinal
///    picks: "latest"/"last" the bottom-most (an email's "latest" the
///    top-most), "first"/"top" the top-most, "second" the second. No
///    ordinal: the one item left, else the choices.
///
/// `None` when no list is found: the caller searches as usual.
fn list_item(
    cands: &[Cand],
    kind: Kind,
    content: &[String],
    ordinal: Option<Ordinal>,
    frame_of: &mut dyn FnMut(&[usize]) -> Option<Frame>,
) -> Option<(LocateOutcome, Vec<Vec<usize>>)> {
    let words: Vec<Vec<String>> = cands.iter().map(|c| deep_words(c.node)).collect();
    let mut areas: Vec<usize> = (0..cands.len())
        .filter(|&i| !cands[i].is_scope && role_is(cands[i].node, &["ScrollArea"]))
        .collect();
    let area_frames: Vec<Option<Frame>> = areas.iter().map(|&i| frame_of(&cands[i].path)).collect();
    let in_area = |a: usize| -> usize {
        (0..cands.len())
            .filter(|&i| cands[i].path.starts_with(&cands[a].path))
            .filter(|&i| role_is(cands[i].node, &["StaticText", "Heading", "Link"]))
            .map(|i| words[i].len())
            .sum()
    };
    if area_frames.iter().all(Option::is_some) && !areas.is_empty() {
        let size: Vec<(usize, f64)> = areas
            .iter()
            .zip(&area_frames)
            .map(|(&i, f)| (i, f.map_or(0.0, |f| f.w * f.h)))
            .collect();
        let mut size = size;
        size.sort_by(|a, b| b.1.total_cmp(&a.1));
        areas = size.into_iter().map(|(i, _)| i).collect();
    } else {
        areas.sort_by_key(|&a| std::cmp::Reverse(in_area(a)));
    }
    if let Some(scope) = cands.iter().position(|c| c.is_scope) {
        areas.push(scope);
    }
    // An email is a row: every area is tried for rows before any for
    // other repeated groups.
    let passes: &[bool] = if kind == Kind::Email {
        &[true, false]
    } else {
        &[false]
    };
    for &rows_only in passes {
        for &area in &areas {
            let Some(items) = dominant_group(cands, &words, area, kind, rows_only, frame_of) else {
                continue;
            };
            return Some(pick_item(
                cands, &words, area, &items, kind, content, ordinal, frame_of,
            ));
        }
    }
    None
}

/// Siblings of one parent with one role: the parent's path, the role and
/// the subrole.
type SiblingKey = (Vec<usize>, String, Option<String>);

/// The dominant group of repeated siblings inside the area at `area`.
fn dominant_group(
    cands: &[Cand],
    words: &[Vec<String>],
    area: usize,
    kind: Kind,
    rows_only: bool,
    frame_of: &mut dyn FnMut(&[usize]) -> Option<Frame>,
) -> Option<Vec<usize>> {
    let roles = if rows_only {
        vec!["Row", "OutlineRow"]
    } else {
        item_roles(kind)
    };
    let top = &cands[area].path;
    // (parent path, role, subrole) -> members, in document order.
    let mut groups: Vec<(SiblingKey, Vec<usize>)> = Vec::new();
    for (i, c) in cands.iter().enumerate() {
        if c.path.len() <= top.len() || !c.path.starts_with(top) || c.is_scope {
            continue;
        }
        if !role_is(c.node, &roles) || words[i].is_empty() {
            continue;
        }
        let key = (
            c.path[..c.path.len() - 1].to_vec(),
            bare(&c.node.role).to_owned(),
            c.node.subrole.clone(),
        );
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, g)) => g.push(i),
            None => groups.push((key, vec![i])),
        }
    }
    let mut lists: Vec<(Vec<usize>, usize)> = Vec::new();
    for (_, g) in groups {
        if g.len() < 2 {
            continue;
        }
        let g = similar_widths(cands, g, frame_of);
        if g.len() < 2 {
            continue;
        }
        let shown: usize = g.iter().map(|&i| words[i].len()).sum();
        lists.push((g, shown));
    }
    // A few big blocks that hold a list carrying most of their words are
    // the page's layout, not the list.
    let inside = |inner: &[usize], outer: &[usize]| {
        inner.iter().all(|&i| {
            outer
                .iter()
                .any(|&o| o != i && cands[i].path.starts_with(&cands[o].path))
        })
    };
    let kept: Vec<&(Vec<usize>, usize)> = lists
        .iter()
        .filter(|(g, shown)| {
            !lists
                .iter()
                .any(|(h, hs)| h.len() >= 3 && inside(h, g) && hs * 2 >= *shown)
        })
        .collect();
    kept.into_iter()
        .max_by_key(|(g, shown)| *shown as i64 + 3 * g.len() as i64)
        .map(|(g, _)| g.clone())
}

/// The members whose width is within a third of the median width, when
/// every frame is known; all of them otherwise. Zero-size ones are dropped.
fn similar_widths(
    cands: &[Cand],
    g: Vec<usize>,
    frame_of: &mut dyn FnMut(&[usize]) -> Option<Frame>,
) -> Vec<usize> {
    let frames: Vec<Option<Frame>> = g.iter().map(|&i| frame_of(&cands[i].path)).collect();
    if frames.iter().any(Option::is_none) {
        return g;
    }
    let mut widths: Vec<f64> = frames.iter().flatten().map(|f| f.w).collect();
    widths.sort_by(f64::total_cmp);
    let median = widths[widths.len() / 2];
    g.into_iter()
        .zip(frames.into_iter().flatten())
        .filter(|(_, f)| f.w > 0.0 && f.h > 0.0 && (f.w - median).abs() <= median / 3.0)
        .map(|(i, _)| i)
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn pick_item(
    cands: &[Cand],
    words: &[Vec<String>],
    area: usize,
    items: &[usize],
    kind: Kind,
    content: &[String],
    ordinal: Option<Ordinal>,
    frame_of: &mut dyn FnMut(&[usize]) -> Option<Frame>,
) -> (LocateOutcome, Vec<Vec<usize>>) {
    // Reading order, and only what is in view, when frames are known.
    let mut items = items.to_vec();
    let frames: Option<Vec<Frame>> = items.iter().map(|&i| frame_of(&cands[i].path)).collect();
    if let Some(frames) = frames {
        let clip = (!cands[area].is_scope)
            .then(|| frame_of(&cands[area].path))
            .flatten();
        let mut keyed: Vec<(usize, Frame)> = items.iter().copied().zip(frames).collect();
        if let Some(clip) = clip {
            let seen: Vec<(usize, Frame)> = keyed
                .iter()
                .copied()
                .filter(|(_, f)| visible_part(*f, &[clip], &[]).is_some())
                .collect();
            if !seen.is_empty() {
                keyed = seen;
            }
        }
        keyed.sort_by(|a, b| a.1.y.total_cmp(&b.1.y).then(a.1.x.total_cmp(&b.1.x)));
        items = keyed.into_iter().map(|(i, _)| i).collect();
    }
    // Description words narrow the items; words no item shows are left out.
    let has = |i: usize, w: &String| words[i].iter().any(|o| o == w || similar(w, o));
    let useful: Vec<&String> = content
        .iter()
        .filter(|w| items.iter().any(|&i| has(i, w)))
        .collect();
    if !useful.is_empty() {
        let score = |i: usize| useful.iter().filter(|w| has(i, w)).count();
        let top = items.iter().map(|&i| score(i)).max().unwrap_or(0);
        if (top as f64) / (useful.len() as f64) >= PARTIAL_THRESHOLD {
            items.retain(|&i| score(i) == top);
        }
    }
    let label = |i: usize| LocateOutcome::Found {
        path: cands[i].path.clone(),
        label: item_label(cands[i].node),
    };
    let pick = match ordinal {
        Some(Ordinal::Latest) if kind == Kind::Email => items.first(),
        Some(Ordinal::Last) | Some(Ordinal::Latest) => items.last(),
        Some(Ordinal::Nth(n)) => n.checked_sub(1).and_then(|n| items.get(n)),
        _ if items.len() == 1 => items.first(),
        _ => None,
    };
    if let Some(&i) = pick {
        return (label(i), Vec::new());
    }
    if ordinal.is_some_and(|o| o != Ordinal::Next) {
        return (LocateOutcome::NotFound, Vec::new());
    }
    // No ordinal: the last few shown, to choose from.
    let start = items.len().saturating_sub(MAX_CANDIDATES);
    let set = &items[start..];
    let labels = set.iter().map(|&i| item_label(cands[i].node)).collect();
    (
        LocateOutcome::Ambiguous { candidates: labels },
        set.iter().map(|&i| cands[i].path.clone()).collect(),
    )
}

/// The role and content words to try, in order: every role word, then
/// only the last one (English head noun: `new tab button`), then only the
/// first (French: `bouton nouvel onglet`), the others read as content.
fn attempts(
    kinds: &[(usize, Kind)],
    content: &[String],
    words: &[String],
) -> Vec<(Vec<Kind>, Vec<String>)> {
    let mut out = vec![(kinds.iter().map(|(_, k)| *k).collect(), content.to_vec())];
    if kinds.len() > 1 {
        for keep in [kinds.len() - 1, 0] {
            let (at, kind) = kinds[keep];
            let len = role_at(words, at).map_or(1, |(_, l)| l);
            let mut rest = words.to_vec();
            rest.drain(at..at + len);
            out.push((vec![kind], rest));
        }
    }
    if !kinds.is_empty() {
        // Role words read as plain words: `delete in the toolbar`.
        out.push((Vec::new(), words.to_vec()));
    }
    out
}

fn found(c: &Cand) -> LocateOutcome {
    LocateOutcome::Found {
        path: c.path.clone(),
        label: display_label(c.node),
    }
}

fn ambiguous(cands: &[Cand], set: &[usize]) -> LocateOutcome {
    let mut labels: Vec<String> = set.iter().map(|&i| display_label(cands[i].node)).collect();
    // Duplicates get the label of the nearest labelled ancestor.
    let dup: Vec<bool> = labels
        .iter()
        .map(|l| labels.iter().filter(|m| *m == l).count() > 1)
        .collect();
    for (k, &i) in set.iter().enumerate() {
        if dup[k] {
            if let Some(ctx) = ancestor_label(cands, &cands[i]) {
                labels[k] = clip(&format!("{} ({ctx})", labels[k]));
            }
        }
    }
    labels.truncate(MAX_CANDIDATES);
    LocateOutcome::Ambiguous { candidates: labels }
}

fn ancestor_label(cands: &[Cand], c: &Cand) -> Option<String> {
    (1..c.path.len()).rev().find_map(|n| {
        let p = &c.path[..n];
        let a = cands.iter().find(|x| x.path == p)?;
        own_label(a.node)
    })
}

/// Score of a candidate for `content`: (tier, minus fuzzy words), or
/// `None` when a word is missing. Without a role word, at least one word
/// must be the element's own.
fn score(c: &Cand, content: &[String], has_kind: bool) -> Option<(u8, i32)> {
    if content.is_empty() {
        return Some((0, 0));
    }
    let mut own_hits = 0;
    let mut fuzzy = 0;
    let mut context = 0;
    for w in content {
        if c.own.iter().any(|o| o == w) {
            own_hits += 1;
        } else if c.own.iter().any(|o| similar(w, o)) {
            own_hits += 1;
            fuzzy += 1;
        } else if c.context.iter().any(|o| o == w || similar(w, o)) {
            context += 1;
        } else {
            return None;
        }
    }
    if own_hits == 0 && !has_kind {
        return None;
    }
    let tier = if context > 0 {
        1
    } else if fuzzy == 0 && same_set(&c.label_words, content) {
        3
    } else {
        2
    };
    Some((tier, -fuzzy))
}

fn same_set(a: &[String], b: &[String]) -> bool {
    a.iter().all(|x| b.contains(x)) && b.iter().all(|x| a.contains(x))
}

/// Light fuzzy match of a said word against an on-screen word.
fn similar(said: &str, shown: &str) -> bool {
    let (a, b) = (said.chars().count(), shown.chars().count());
    if a >= 3 && shown.starts_with(said) {
        return true;
    }
    if shown.strip_suffix('s') == Some(said) || said.strip_suffix('s') == Some(shown) {
        return true;
    }
    if a < 4 || b < 4 || said.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    let limit = if a.max(b) >= 8 { 2 } else { 1 };
    edit_distance(said, shown) <= limit
}

/// Breaks a tie the way the eye does: an element in an open sheet, dialog
/// or popover wins over one behind it, then a control wins over plain text
/// or an image that says the same. A tie that is still a tie stays one
/// (the caller asks which).
fn prefer_in_front(cands: &[Cand], set: Vec<usize>) -> Vec<usize> {
    let keep_if = |set: Vec<usize>, pred: &dyn Fn(&Cand) -> bool| {
        let kept: Vec<usize> = set.iter().copied().filter(|&i| pred(&cands[i])).collect();
        if kept.is_empty() {
            set
        } else {
            kept
        }
    };
    if set.len() < 2 {
        return set;
    }
    let set = keep_if(set, &|c| c.modal);
    keep_if(set, &|c| !is_decoration(c.node))
}

/// Drops an element when a smaller one inside it also matches, unless the
/// smaller ones are only the text or image of a control.
fn prune_nested(cands: &[Cand], set: Vec<usize>) -> Vec<usize> {
    set.iter()
        .copied()
        .filter(|&a| {
            let inner: Vec<usize> = set
                .iter()
                .copied()
                .filter(|&d| d != a && cands[d].path.starts_with(&cands[a].path))
                .collect();
            inner.is_empty()
                || (!is_container(cands[a].node)
                    && inner.iter().all(|&d| is_decoration(cands[d].node)))
        })
        .filter(|&d| {
            // A decoration kept out by its control above.
            !(is_decoration(cands[d].node)
                && set.iter().any(|&a| {
                    a != d
                        && cands[d].path.starts_with(&cands[a].path)
                        && !is_container(cands[a].node)
                        && !is_decoration(cands[a].node)
                }))
        })
        .collect()
}

fn pick_ordinal(
    cands: &[Cand],
    set: Vec<usize>,
    ordinal: Option<Ordinal>,
    frame_of: &mut dyn FnMut(&[usize]) -> Option<reflex_ax::Frame>,
) -> LocateOutcome {
    // Siblings first: one parent's children when one parent holds most.
    let parent = |i: usize| &cands[i].path[..cands[i].path.len().saturating_sub(1)];
    let mut groups: Vec<(&[usize], Vec<usize>)> = Vec::new();
    for &i in &set {
        match groups.iter_mut().find(|(p, _)| *p == parent(i)) {
            Some((_, g)) => g.push(i),
            None => groups.push((parent(i), vec![i])),
        }
    }
    groups.sort_by_key(|(_, g)| std::cmp::Reverse(g.len()));
    let mut chosen = if groups.len() == 1 || groups[0].1.len() > groups[1].1.len() {
        groups[0].1.clone()
    } else {
        set
    };
    // Reading order by position when every frame is known.
    let keyed: Option<Vec<(usize, (i64, i64))>> = chosen
        .iter()
        .map(|&i| {
            frame_of(&cands[i].path).map(|f| {
                let line = ((f.y + f.h / 2.0) / 10.0).floor() as i64;
                (i, (line, f.x.floor() as i64))
            })
        })
        .collect();
    if let Some(mut keyed) = keyed {
        keyed.sort_by_key(|(i, k)| (*k, *i));
        chosen = keyed.into_iter().map(|(i, _)| i).collect();
    }
    let pick = match ordinal {
        Some(Ordinal::Nth(n)) => n.checked_sub(1).and_then(|n| chosen.get(n)),
        Some(Ordinal::Last) | Some(Ordinal::Latest) => chosen.last(),
        _ => None,
    };
    pick.map_or(LocateOutcome::NotFound, |&i| found(&cands[i]))
}

/// The window the search runs in: see [`find_with_frames`].
fn scope_path(tree: &AxTree) -> Vec<usize> {
    let windows: Vec<usize> = tree
        .root
        .children
        .iter()
        .enumerate()
        .filter(|(_, c)| role_is(c, &["Window"]))
        .map(|(i, _)| i)
        .collect();
    let focused = windows
        .iter()
        .find(|&&i| tree.root.children[i].focused_node().is_some());
    match focused.or(windows.first()) {
        Some(&i) => vec![i],
        None => Vec::new(),
    }
}

/// Every element of the front window outside menus, in document order.
fn candidates(tree: &AxTree) -> Vec<Cand<'_>> {
    fn go<'a>(
        node: &'a AxNode,
        path: &mut Vec<usize>,
        parent_role: &str,
        context: &mut Vec<String>,
        is_scope: bool,
        modal: bool,
        out: &mut Vec<Cand<'a>>,
    ) {
        if is_menu(node) {
            return;
        }
        let modal = modal || (!is_scope && is_modal(node));
        let own = own_words(node);
        out.push(Cand {
            path: path.clone(),
            node,
            parent_role: parent_role.to_owned(),
            label_words: own_label(node).map(|l| text_words(&l)).unwrap_or_default(),
            own: own.clone(),
            context: context.clone(),
            is_scope,
            modal,
        });
        let added = if is_secure(node) { 0 } else { own.len() };
        if !is_secure(node) {
            context.extend(own);
        }
        for (i, child) in node.children.iter().enumerate() {
            path.push(i);
            go(child, path, &node.role, context, false, modal, out);
            path.pop();
        }
        context.truncate(context.len() - added);
    }
    let scope = scope_path(tree);
    let mut out = Vec::new();
    if let Some(root) = tree.root.at_path(&scope) {
        let parent = if scope.is_empty() {
            ""
        } else {
            &tree.root.role
        };
        let mut path = scope.clone();
        go(
            root,
            &mut path,
            parent,
            &mut Vec::new(),
            true,
            false,
            &mut out,
        );
    }
    out
}

/// An element's own words. A secure field: its title only.
fn own_words(node: &AxNode) -> Vec<String> {
    if is_secure(node) {
        return node.title.as_deref().map(text_words).unwrap_or_default();
    }
    let mut out = Vec::new();
    for t in [
        &node.title,
        &node.description,
        &node.value,
        &node.identifier,
    ]
    .into_iter()
    .flatten()
    {
        out.extend(text_words(t));
    }
    if own_label(node).is_none() && role_is(node, &["Row", "OutlineRow", "Cell"]) {
        for t in inner_texts(node) {
            out.extend(text_words(&t));
        }
    }
    out
}

/// The text shown inside a row or cell: titles and values of its text
/// descendants (secure ones never), at most 6, 3 levels deep.
fn inner_texts(node: &AxNode) -> Vec<String> {
    fn go(n: &AxNode, depth: usize, out: &mut Vec<String>) {
        if depth > 3 || out.len() >= 6 || is_secure(n) {
            return;
        }
        if role_is(n, &["StaticText", "TextField", "Link", "Heading"]) {
            for t in [&n.title, &n.value].into_iter().flatten() {
                if !t.trim().is_empty() && out.len() < 6 {
                    out.push(t.trim().to_owned());
                }
            }
        }
        for c in &n.children {
            go(c, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    for c in &node.children {
        go(c, 1, &mut out);
    }
    out
}

/// The label an element shows of its own: its title, else its
/// description, else (for text, cells and links, never a secure field) its
/// value.
fn own_label(node: &AxNode) -> Option<String> {
    let pick = |t: &Option<String>| {
        t.as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
    };
    if is_secure(node) {
        return pick(&node.title);
    }
    pick(&node.title)
        .or_else(|| pick(&node.description))
        .or_else(|| {
            if role_is(node, &["StaticText", "Cell", "Link", "Heading"]) {
                pick(&node.value)
            } else {
                None
            }
        })
}

/// The label returned for an element: its own label, else the text inside
/// a row or cell, else a role word. Never a secure value.
fn display_label(node: &AxNode) -> String {
    let label = own_label(node)
        .or_else(|| {
            let inner = inner_texts(node);
            (role_is(node, &["Row", "OutlineRow", "Cell"]) && !inner.is_empty())
                .then(|| inner.into_iter().take(3).collect::<Vec<_>>().join(" "))
        })
        .unwrap_or_else(|| role_label(node).to_owned());
    clip(&label)
}

fn clip(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= MAX_LABEL_CHARS {
        return text;
    }
    let mut out: String = text.chars().take(MAX_LABEL_CHARS - 1).collect();
    out.push('…');
    out
}

// ---------------------------------------------------------------------------
// Drawing: the app named, the answer to "which one?", what is on screen
// ---------------------------------------------------------------------------

/// The smallest visible side worth drawing round, in points.
pub const MIN_VISIBLE: f64 = 4.0;

/// True when `said` (the normalized words of [`LocateRequest::app`]) names
/// the app called `name` (a display name, other name or bundle id):
/// the same words, accents and case folded, with or without a trailing
/// `app`; or the last part of a bundle id.
pub fn names_app(said: &str, name: &str) -> bool {
    let said: Vec<String> = text_words(said);
    if said.is_empty() {
        return false;
    }
    let mut words = text_words(name);
    if words == said {
        return true;
    }
    while words
        .last()
        .is_some_and(|w| APP_TRAILING.contains(&w.as_str()))
    {
        words.pop();
    }
    if !words.is_empty() && words == said {
        return true;
    }
    let name = name.trim();
    name.contains('.')
        && !name.contains(char::is_whitespace)
        && said.len() == 1
        && name
            .rsplit('.')
            .next()
            .is_some_and(|last| fold(last) == said[0])
}

/// True when `said` is the first word or words of the app called `name`
/// ("t3" for "T3 Code"): for dropping the name of the app in front from a
/// description.
pub fn names_app_start(said: &str, name: &str) -> bool {
    let said = text_words(said);
    let name = text_words(name);
    !said.is_empty() && said.len() <= name.len() && name[..said.len()] == said[..]
}

/// The candidate an answer to "Which one?" picks, by index into
/// `candidates` (the labels [`LocateOutcome::Ambiguous`] gave): an ordinal
/// or a number (`the second one`, `2`, `last`), or words found in exactly
/// one label (`the one in drafts`). `None` when it picks none, or more than
/// one.
pub fn pick_answer(answer: &str, candidates: &[String]) -> Option<usize> {
    let mut words: Vec<String> = command_words(answer)
        .into_iter()
        .filter(|w| !is_stop(w) && !matches!(w.as_str(), "one" | "celui" | "celle"))
        .collect();
    // "the one in drafts": `one` is read as the number 1.
    if words.len() > 1 {
        words.retain(|w| w != "1");
    }
    if words.is_empty() || candidates.is_empty() {
        return None;
    }
    // "the second one" (normalized `second 1`), "last", "2".
    let n = words
        .iter()
        .find_map(|w| match ordinal_of(w) {
            Some(Ordinal::Nth(n)) => Some(n),
            Some(Ordinal::Last) | Some(Ordinal::Latest) => Some(candidates.len()),
            _ => None,
        })
        .or_else(|| match words.as_slice() {
            [w] => w.parse::<usize>().ok(),
            _ => None,
        });
    if let Some(n) = n {
        return (1..=candidates.len()).contains(&n).then(|| n - 1);
    }
    let fits: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, label)| {
            let shown = text_words(label);
            words
                .iter()
                .all(|w| shown.iter().any(|s| s == w || similar(w, s)))
        })
        .map(|(i, _)| i)
        .collect();
    match fits.as_slice() {
        [one] => Some(*one),
        _ => {
            // Several fit: the one whose label is exactly the words.
            let exact: Vec<usize> = fits
                .into_iter()
                .filter(|&i| same_set(&text_words(&candidates[i]), &words))
                .collect();
            (exact.len() == 1).then(|| exact[0])
        }
    }
}

/// The ancestors of the element at `path` that cut off what is shown of
/// it: its scroll areas and its window, nearest first, as paths from the
/// root.
pub fn clip_paths(tree: &AxTree, path: &[usize]) -> Vec<Vec<usize>> {
    (0..path.len())
        .rev()
        .filter(|&n| {
            tree.root
                .at_path(&path[..n])
                .is_some_and(|a| role_is(a, &["ScrollArea", "Window"]))
        })
        .map(|n| path[..n].to_vec())
        .collect()
}

/// The part of `frame` that can be seen: inside every one of `clips` (the
/// frames of its scroll areas and window) and inside the display it
/// overlaps most. `displays` empty: displays unknown, not checked. `None`
/// when no part, or a part thinner than [`MIN_VISIBLE`], is on screen:
/// the element is scrolled out of view or off every display.
///
/// Frames and displays are in global points (origin at the top left of
/// the main display, as accessibility frames and `CGDisplayBounds` are): a
/// display to the left of the main one has a negative `x`, one above it a
/// negative `y`, and nothing here assumes the main display.
pub fn visible_part(frame: Frame, clips: &[Frame], displays: &[Frame]) -> Option<Frame> {
    let mut part = frame;
    for c in clips {
        part = intersect(part, *c)?;
    }
    if !displays.is_empty() {
        let d = display_of(part, displays)?;
        part = intersect(part, d)?;
    }
    (part.w >= MIN_VISIBLE && part.h >= MIN_VISIBLE).then_some(part)
}

/// The display `frame` overlaps most, in global points (see
/// [`visible_part`]). `None` when it overlaps none (or `displays` is
/// empty).
pub fn display_of(frame: Frame, displays: &[Frame]) -> Option<Frame> {
    displays
        .iter()
        .filter_map(|d| intersect(frame, *d).map(|i| (*d, i.w * i.h)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(d, _)| d)
}

fn intersect(a: Frame, b: Frame) -> Option<Frame> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let r = (a.x + a.w).min(b.x + b.w);
    let bottom = (a.y + a.h).min(b.y + b.h);
    (r > x && bottom > y).then_some(Frame {
        x,
        y,
        w: r - x,
        h: bottom - y,
    })
}

// ---------------------------------------------------------------------------
// The next event
// ---------------------------------------------------------------------------

/// When an event starts and, if said, ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventTime {
    /// Start.
    pub start: CivilTime,
    /// End, when the text gives one.
    pub end: Option<CivilTime>,
}

/// The path of the next event in a calendar-like snapshot, for "my next
/// meeting".
///
/// An event is any element outside menus whose title, description or
/// value (never a secure one) [`parse_event_time`] reads, in document
/// order. The pick, against `now`:
/// 1. the earliest event starting at or after `now` today;
/// 2. else an event in progress (started, end after `now`): the current
///    one, the latest started;
/// 3. else the earliest event starting on a later day.
///
/// Ties go to the first in document order. `None` when no element parses
/// or every event is over.
pub fn next_event(tree: &AxTree, now: CivilTime) -> Option<Vec<usize>> {
    let events: Vec<(Vec<usize>, EventTime)> = candidates(tree)
        .into_iter()
        .filter(|c| !c.is_scope)
        .filter_map(|c| event_time_of(c.node, now).map(|t| (c.path, t)))
        .collect();
    let today = events
        .iter()
        .filter(|(_, t)| t.start >= now && t.start.same_day(&now))
        .min_by_key(|(_, t)| t.start);
    let current = events
        .iter()
        .filter(|(_, t)| t.start < now && t.end.is_some_and(|e| e > now))
        .max_by_key(|(_, t)| t.start);
    let later = events
        .iter()
        .filter(|(_, t)| t.start >= now)
        .min_by_key(|(_, t)| t.start);
    today.or(current).or(later).map(|(p, _)| p.clone())
}

fn event_texts(node: &AxNode) -> Vec<&str> {
    if is_secure(node) {
        return node.title.as_deref().into_iter().collect();
    }
    [&node.title, &node.description, &node.value]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect()
}

fn event_time_of(node: &AxNode, now: CivilTime) -> Option<EventTime> {
    event_texts(node)
        .into_iter()
        .find_map(|t| parse_event_time(t, now))
}

/// The label of an event: the first text that is no date, else the part
/// of the event text before its first comma.
fn event_label(node: &AxNode) -> String {
    let texts = event_texts(node);
    let reference = CivilTime {
        year: 2000,
        month: 1,
        day: 1,
        hour: 0,
        minute: 0,
    };
    if let Some(t) = texts
        .iter()
        .find(|t| !t.trim().is_empty() && parse_event_time(t, reference).is_none())
    {
        return clip(t);
    }
    texts
        .first()
        .map(|t| clip(t.split(',').next().unwrap_or(t)))
        .unwrap_or_else(|| "event".to_owned())
}

/// Reads the start (and end) of an event from the text macOS puts in an
/// event element, in English or French. `today` gives the year when the
/// text has none and the meaning of `today` / `tomorrow`.
///
/// Covered:
/// - dates: `16 December 2026`, `16 déc. 2026`, `mercredi 16 décembre`,
///   `December 16, 2026`, `Wednesday, Dec 16`, `16th December`, `1er
///   janvier`, `2026-12-16` (also `2026-12-16T14:00`), `16/12/2026`,
///   `12/16/2026`, `16.12.2026`, `16/12`; `today` / `aujourd'hui`,
///   `tomorrow` / `demain`, `yesterday` / `hier`. Weekday names are
///   skipped. A numeric date with both parts at most 12 is day/month,
///   unless the text has AM/PM, then month/day. Without a year: `today`'s.
/// - times: `14:00`, `14h`, `14h30`, `14 h 30`, `2:00 PM`, `2 PM`, `2pm`,
///   `2:00p.m.`, `noon` / `midi`, `midnight` / `minuit`.
/// - the first date and the first time make the start; the second time
///   (with the second date, if any) the end: `14:00 to 15:00`, `de 14:00 à
///   15:00`, `2:00–3:00 PM` is not combined (the end needs its own AM/PM).
///
/// `None` without both a date and a time (all-day events, bare times).
pub fn parse_event_time(text: &str, today: CivilTime) -> Option<EventTime> {
    let tokens = date_tokens(text);
    let us_order = tokens.iter().any(|t| {
        matches!(t.as_str(), "am" | "pm")
            || (t.starts_with(|c: char| c.is_ascii_digit())
                && (t.ends_with("am") || t.ends_with("pm")))
    });
    let mut dates: Vec<CivilTime> = Vec::new();
    let mut times: Vec<(u32, u32)> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if let Some((d, used)) = date_at(&tokens, i, today, us_order) {
            dates.push(d);
            i += used;
        } else if let Some((t, used)) = time_at(&tokens, i) {
            times.push(t);
            i += used;
        } else {
            i += 1;
        }
    }
    let day = *dates.first()?;
    let (h, m) = *times.first()?;
    let start = day.at(h, m);
    let end = times.get(1).map(|&(h, m)| {
        let end = dates.get(1).copied().unwrap_or(day).at(h, m);
        if end < start {
            end.plus_days(1)
        } else {
            end
        }
    });
    Some(EventTime { start, end })
}

fn date_tokens(text: &str) -> Vec<String> {
    let mut s = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{2013}' | '\u{2014}' | '\u{2212}' => s.push_str(" - "),
            ',' | ';' | '(' | ')' | '|' | '\'' | '\u{2019}' | '\u{a0}' | '\u{202f}' => s.push(' '),
            c => s.push(c),
        }
    }
    let s = fold(&s);
    let mut out = Vec::new();
    for tok in s.split_whitespace() {
        let tok: String = if tok.chars().any(|c| c.is_alphabetic()) && !is_iso(tok) {
            tok.chars().filter(|&c| c != '.').collect()
        } else {
            tok.trim_end_matches('.').to_owned()
        };
        if is_iso(&tok) {
            match tok.split_once('t') {
                Some((d, t)) => {
                    out.push(d.to_owned());
                    out.push(t.to_owned());
                }
                None => out.push(tok),
            }
            continue;
        }
        for (k, part) in tok.split('-').enumerate() {
            if k > 0 {
                out.push("-".to_owned());
            }
            if !part.is_empty() {
                out.push(part.to_owned());
            }
        }
    }
    out
}

fn is_iso(tok: &str) -> bool {
    let date = tok.split('t').next().unwrap_or(tok);
    let parts: Vec<&str> = date.split('-').collect();
    parts.len() == 3
        && parts[0].len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

fn month_of(word: &str) -> Option<u32> {
    const MONTHS: &[&[&str]] = &[
        &["january", "jan", "janvier", "janv"],
        &["february", "feb", "fevrier", "fevr", "fev"],
        &["march", "mar", "mars"],
        &["april", "apr", "avril", "avr"],
        &["may", "mai"],
        &["june", "jun", "juin"],
        &["july", "jul", "juillet", "juil"],
        &["august", "aug", "aout"],
        &["september", "sep", "sept", "septembre"],
        &["october", "oct", "octobre"],
        &["november", "nov", "novembre"],
        &["december", "dec", "decembre"],
    ];
    MONTHS
        .iter()
        .position(|names| names.contains(&word))
        .map(|p| p as u32 + 1)
}

/// A day of the month: `16`, `16th`, `1st`, `1er`.
fn day_of(word: &str) -> Option<u32> {
    let digits = word
        .strip_suffix("st")
        .or_else(|| word.strip_suffix("nd"))
        .or_else(|| word.strip_suffix("rd"))
        .or_else(|| word.strip_suffix("th"))
        .or_else(|| word.strip_suffix("er"))
        .unwrap_or(word);
    if digits.is_empty() || digits.len() > 2 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|d| (1..=31).contains(d))
}

fn year_of(word: &str) -> Option<i32> {
    (word.len() == 4 && word.chars().all(|c| c.is_ascii_digit()))
        .then(|| word.parse().ok())
        .flatten()
}

fn date_at(t: &[String], i: usize, today: CivilTime, us_order: bool) -> Option<(CivilTime, usize)> {
    let w = t[i].as_str();
    let on = |y: i32, m: u32, d: u32| CivilTime::new(y, m, d, 0, 0);
    match w {
        "today" | "aujourd" | "aujourdhui" => {
            let used = if t.get(i + 1).is_some_and(|n| n == "hui") {
                2
            } else {
                1
            };
            return Some((today.at(0, 0), used));
        }
        "tomorrow" | "demain" => return Some((today.at(0, 0).plus_days(1), 1)),
        "yesterday" | "hier" => return Some((today.at(0, 0).plus_days(-1), 1)),
        _ => {}
    }
    if is_iso(w) {
        let p: Vec<u32> = w.split('-').filter_map(|p| p.parse().ok()).collect();
        return on(p[0] as i32, p[1], p[2]).map(|d| (d, 1));
    }
    for sep in ['/', '.'] {
        let parts: Vec<&str> = w.split(sep).collect();
        let numeric = parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
        if !numeric || !(parts.len() == 3 || (sep == '/' && parts.len() == 2)) {
            continue;
        }
        let a: u32 = parts[0].parse().ok()?;
        let b: u32 = parts[1].parse().ok()?;
        let year = match parts.get(2) {
            Some(y) if y.len() == 4 => y.parse().ok()?,
            Some(y) if y.len() == 2 => 2000 + y.parse::<i32>().ok()?,
            Some(_) => return None,
            None => today.year,
        };
        let (m, d) = if a > 12 {
            (b, a)
        } else if b > 12 || us_order {
            (a, b)
        } else {
            (b, a)
        };
        return on(year, m, d).map(|d| (d, 1));
    }
    // 16 December [2026]
    if let (Some(d), Some(m)) = (day_of(w), t.get(i + 1).and_then(|n| month_of(n))) {
        let (year, used) = match t.get(i + 2).and_then(|y| year_of(y)) {
            Some(y) => (y, 3),
            None => (today.year, 2),
        };
        return on(year, m, d).map(|d| (d, used));
    }
    // December 16[,] [2026]: not when a month follows the day (`mar 16 déc`
    // is a weekday, a day and a month).
    if let (Some(m), Some(d)) = (month_of(w), t.get(i + 1).and_then(|n| day_of(n))) {
        if t.get(i + 2).is_some_and(|n| month_of(n).is_some()) {
            return None;
        }
        let (year, used) = match t.get(i + 2).and_then(|y| year_of(y)) {
            Some(y) => (y, 3),
            None => (today.year, 2),
        };
        return on(year, m, d).map(|d| (d, used));
    }
    None
}

fn time_at(t: &[String], i: usize) -> Option<((u32, u32), usize)> {
    let w = t[i].as_str();
    match w {
        "noon" | "midi" => return Some(((12, 0), 1)),
        "midnight" | "minuit" => return Some(((0, 0), 1)),
        _ => {}
    }
    let next = t.get(i + 1).map(String::as_str);
    let marker = |s: Option<&str>| match s {
        Some("am") => Some(false),
        Some("pm") => Some(true),
        _ => None,
    };
    let (body, attached) = if let Some(b) = w.strip_suffix("am") {
        (b, Some(false))
    } else if let Some(b) = w.strip_suffix("pm") {
        (b, Some(true))
    } else {
        (w, None)
    };
    if body.is_empty() || !body.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let digits = |s: &str| !s.is_empty() && s.len() <= 2 && s.chars().all(|c| c.is_ascii_digit());
    let (h, m, mut used, mut pm, clock) = if let Some((h, rest)) = body.split_once(':') {
        let m = rest.split(':').next().unwrap_or("");
        if !digits(h) || m.len() != 2 || !digits(m) {
            return None;
        }
        (
            h.parse::<u32>().ok()?,
            m.parse::<u32>().ok()?,
            1,
            attached,
            true,
        )
    } else if let Some((h, m)) = body.split_once('h') {
        if !digits(h) || !(m.is_empty() || digits(m)) {
            return None;
        }
        (
            h.parse().ok()?,
            if m.is_empty() { 0 } else { m.parse().ok()? },
            1,
            attached,
            true,
        )
    } else if digits(body) {
        let h: u32 = body.parse().ok()?;
        if attached.is_some() {
            (h, 0, 1, attached, false)
        } else if next == Some("h") {
            // 14 h [30]
            match t.get(i + 2).filter(|n| n.len() == 2 && digits(n)) {
                Some(m) => (h, m.parse().ok()?, 3, None, true),
                None => (h, 0, 2, None, true),
            }
        } else if marker(next).is_some() {
            (h, 0, 2, marker(next), false)
        } else {
            return None;
        }
    } else {
        return None;
    };
    if pm.is_none() && clock && used == 1 {
        if let Some(p) = marker(next) {
            pm = Some(p);
            used = 2;
        }
    }
    let h = match pm {
        Some(_) if !(1..=12).contains(&h) => return None,
        Some(true) if h < 12 => h + 12,
        Some(false) if h == 12 => 0,
        _ => h,
    };
    (h < 24 && m < 60).then_some(((h, m), used))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_round_trip() {
        for (y, m, d) in [(1970, 1, 1), (2026, 12, 31), (2028, 2, 29), (2000, 3, 1)] {
            assert_eq!(civil_from_days(days_from_civil(y, m, d)), (y, m, d));
        }
        let t = CivilTime::new(2026, 12, 31, 9, 0).unwrap();
        assert_eq!(t.plus_days(1), CivilTime::new(2027, 1, 1, 9, 0).unwrap());
    }
}
