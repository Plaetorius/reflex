//! The fixture's state machine, shared by the headless world and the native
//! window so the two cannot drift.

use crate::{ids, titles, APP_ID, BUNDLE_ID, SEND_MESSAGE_CALL, URL_SCHEME, WINDOW_TITLE};
use reflex_types::{ActError, AppId, AxNode, AxTree, Direction, KeyChord, Selector, StepAction};
use std::fmt;

/// One contact the fixture knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Contact {
    /// User id, for example `U1`.
    pub id: &'static str,
    /// Display name, for example `Jack Smith`.
    pub name: &'static str,
}

/// The fixture's contacts, in display order.
pub const CONTACTS: [Contact; 4] = [
    Contact {
        id: "U1",
        name: "Jack Smith",
    },
    Contact {
        id: "U2",
        name: "Jack Jones",
    },
    Contact {
        id: "U3",
        name: "Maria Garcia",
    },
    Contact {
        id: "U4",
        name: "Wei Chen",
    },
];

impl Contact {
    /// The contact with this user id, compared without regard to case.
    pub fn by_id(user_id: &str) -> Option<Contact> {
        CONTACTS
            .iter()
            .copied()
            .find(|c| c.id.eq_ignore_ascii_case(user_id.trim()))
    }

    fn index(&self) -> usize {
        CONTACTS.iter().position(|c| c == self).unwrap_or(0)
    }
}

/// An element of the fixture's window, as the model knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Element {
    /// The main window.
    Window,
    /// The search field.
    Search,
    /// The results list.
    Results,
    /// The result row of a contact.
    ResultRow(Contact),
    /// The message field.
    Message,
    /// The Send button.
    Send,
    /// The transcript list.
    Transcript,
    /// A transcript row, by zero-based position.
    TranscriptRow(usize),
    /// The Delete button.
    Delete,
    /// The Cancel button.
    Cancel,
    /// The secure password field.
    Password,
    /// The Mute checkbox.
    Mute,
    /// The status label.
    Status,
    /// The reaction grid group.
    Reaction,
    /// A reaction grid cell, by index `0..9`.
    ReactionCell(usize),
    /// The reaction counter label.
    ReactionCount,
}

impl Element {
    /// The element a contract identifier names, if any.
    pub fn from_identifier(id: &str) -> Option<Element> {
        Some(match id {
            ids::WINDOW => Element::Window,
            ids::SEARCH => Element::Search,
            ids::RESULTS => Element::Results,
            ids::MESSAGE => Element::Message,
            ids::SEND => Element::Send,
            ids::TRANSCRIPT => Element::Transcript,
            ids::DELETE => Element::Delete,
            ids::CANCEL => Element::Cancel,
            ids::PASSWORD => Element::Password,
            ids::MUTE => Element::Mute,
            ids::STATUS => Element::Status,
            ids::REACTION => Element::Reaction,
            ids::REACTION_COUNT => Element::ReactionCount,
            other => {
                if let Some(user) = other.strip_prefix(ids::RESULT_ROW_PREFIX) {
                    Element::ResultRow(Contact::by_id(user)?)
                } else if let Some(n) = other.strip_prefix(ids::TRANSCRIPT_ROW_PREFIX) {
                    Element::TranscriptRow(n.parse().ok()?)
                } else {
                    let n = other.strip_prefix(ids::CELL_PREFIX)?;
                    let i: usize = n.parse().ok()?;
                    if i >= REACTION_CELLS {
                        return None;
                    }
                    Element::ReactionCell(i)
                }
            }
        })
    }

    /// The focusable element this is, if it can take keyboard focus.
    fn as_focus(self) -> Option<Focus> {
        Some(match self {
            Element::Search => Focus::Search,
            Element::Message => Focus::Message,
            Element::Send => Focus::Send,
            Element::Delete => Focus::Delete,
            Element::Cancel => Focus::Cancel,
            Element::Password => Focus::Password,
            Element::Mute => Focus::Mute,
            _ => return None,
        })
    }
}

/// An element that can hold keyboard focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Focus {
    /// The search field.
    Search,
    /// The message field. Only while a conversation is open.
    Message,
    /// The Send button. Only while a conversation is open.
    Send,
    /// The Delete button.
    Delete,
    /// The Cancel button.
    Cancel,
    /// The secure password field.
    Password,
    /// The Mute checkbox.
    Mute,
}

impl Focus {
    /// `tab` order.
    const ORDER: [Focus; 7] = [
        Focus::Search,
        Focus::Message,
        Focus::Send,
        Focus::Delete,
        Focus::Cancel,
        Focus::Password,
        Focus::Mute,
    ];

    /// The contract identifier of this element.
    pub fn identifier(self) -> &'static str {
        match self {
            Focus::Search => ids::SEARCH,
            Focus::Message => ids::MESSAGE,
            Focus::Send => ids::SEND,
            Focus::Delete => ids::DELETE,
            Focus::Cancel => ids::CANCEL,
            Focus::Password => ids::PASSWORD,
            Focus::Mute => ids::MUTE,
        }
    }

    /// True for the text fields: search, message and password.
    pub fn is_text_field(self) -> bool {
        matches!(self, Focus::Search | Focus::Message | Focus::Password)
    }
}

/// Which optional routes the model accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// [`StepAction::Call`] of [`SEND_MESSAGE_CALL`] is available.
    pub api: bool,
    /// [`StepAction::Click`] is available (it needs a vision backend in a
    /// real app, so it is off by default).
    pub pixel: bool,
}

impl Default for Capabilities {
    fn default() -> Self {
        Capabilities {
            api: true,
            pixel: false,
        }
    }
}

/// A message that was sent, in the order of sending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentMessage {
    /// The contact's user id.
    pub user_id: String,
    /// The message text.
    pub text: String,
}

/// Password text that never prints.
#[derive(Clone, Default, PartialEq, Eq)]
struct Secret(String);

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// The fixture's whole state and behaviour, without threads or platform code.
///
/// Every mutating method either succeeds or leaves the model unchanged. The
/// status line only changes when something else changes (scrolling excepted,
/// whose only visible effect is the status line), so a no-op is invisible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixtureModel {
    search: String,
    message: String,
    password: Secret,
    mute: bool,
    open: Option<Contact>,
    transcripts: [Vec<String>; CONTACTS.len()],
    sent: Vec<SentMessage>,
    focus: Option<Focus>,
    frontmost: bool,
    status: String,
    reaction: Reaction,
    running: bool,
}

/// Number of cells in the reaction grid.
pub const REACTION_CELLS: usize = 9;

/// The reaction grid: where the target is, how often it was hit, and the
/// generator that picks the next cell.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reaction {
    target: usize,
    count: u64,
    rng: u64,
}

impl Reaction {
    fn from_seed(seed: u64) -> Self {
        let mut r = Reaction {
            target: 0,
            count: 0,
            rng: seed,
        };
        r.target = (r.next() % REACTION_CELLS as u64) as usize;
        r
    }

    /// SplitMix64: small, deterministic and well mixed for any seed.
    fn next(&mut self) -> u64 {
        self.rng = self.rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Moves the target to one of the eight other cells and counts the hit.
    fn hit(&mut self) {
        let step = 1 + (self.next() % (REACTION_CELLS as u64 - 1)) as usize;
        self.target = (self.target + step) % REACTION_CELLS;
        self.count += 1;
    }
}

impl Default for FixtureModel {
    fn default() -> Self {
        Self::new()
    }
}

const READY: &str = "Ready";

impl FixtureModel {
    /// The initial state: frontmost, search focused and empty, no
    /// conversation open, nothing sent, not muted, status `Ready`.
    pub fn new() -> Self {
        FixtureModel {
            search: String::new(),
            message: String::new(),
            password: Secret::default(),
            mute: false,
            open: None,
            transcripts: Default::default(),
            sent: Vec::new(),
            focus: Some(Focus::Search),
            frontmost: true,
            status: READY.to_owned(),
            reaction: Reaction::from_seed(0),
            running: true,
        }
    }

    // ----- reading -----

    /// The search field's text.
    pub fn search(&self) -> &str {
        &self.search
    }

    /// The message field's text.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// True when the password field holds text. The text itself is never
    /// readable.
    pub fn has_password(&self) -> bool {
        !self.password.0.is_empty()
    }

    /// True when the Mute checkbox is on.
    pub fn muted(&self) -> bool {
        self.mute
    }

    /// The contact whose conversation is open.
    pub fn open_conversation(&self) -> Option<Contact> {
        self.open
    }

    /// The focused element, if any.
    pub fn focus(&self) -> Option<Focus> {
        self.focus
    }

    /// True when the app is running: from the start, after a launch or a
    /// deep link (which launches a real app), false after a quit.
    pub fn running(&self) -> bool {
        self.running
    }

    /// True when the app is frontmost.
    pub fn frontmost(&self) -> bool {
        self.frontmost
    }

    /// The status line.
    pub fn status(&self) -> &str {
        &self.status
    }

    /// The contacts matching the search text by case-insensitive substring.
    /// Empty search text means no results.
    pub fn results(&self) -> Vec<Contact> {
        let needle = self.search.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        CONTACTS
            .iter()
            .copied()
            .filter(|c| c.name.to_lowercase().contains(&needle))
            .collect()
    }

    /// The transcript on screen: the open conversation's messages, or
    /// nothing when no conversation is open.
    pub fn transcript(&self) -> &[String] {
        match self.open {
            Some(c) => &self.transcripts[c.index()],
            None => &[],
        }
    }

    /// The transcript of one contact, whether or not it is open. Empty for
    /// an unknown user id.
    pub fn transcript_of(&self, user_id: &str) -> &[String] {
        match Contact::by_id(user_id) {
            Some(c) => &self.transcripts[c.index()],
            None => &[],
        }
    }

    /// Every message sent since the last reset, in order. Deleting a
    /// transcript does not remove entries here.
    pub fn sent_messages(&self) -> &[SentMessage] {
        &self.sent
    }

    /// The window title: `Fixture` or `Fixture - <contact name>`.
    pub fn window_title(&self) -> String {
        match self.open {
            Some(c) => format!("{WINDOW_TITLE} - {}", c.name),
            None => WINDOW_TITLE.to_owned(),
        }
    }

    /// True when the message field and the Send button accept input.
    pub fn conversation_controls_enabled(&self) -> bool {
        self.open.is_some()
    }

    /// True when `element` can take focus now.
    pub fn can_focus(&self, focus: Focus) -> bool {
        match focus {
            Focus::Message | Focus::Send => self.open.is_some(),
            _ => true,
        }
    }

    /// True when the password changed between `self` and `other`, without
    /// revealing either value.
    pub fn password_differs(&self, other: &FixtureModel) -> bool {
        self.password != other.password
    }

    /// The accessibility tree of the fixture, as `AxSource::snapshot` returns
    /// it. The password value is never present.
    pub fn tree(&self) -> AxTree {
        let focused = |f: Focus| self.focus == Some(f);
        let node = |role: &str, id: &str| {
            let mut n = AxNode::new(role);
            n.identifier = Some(id.to_owned());
            n
        };
        let conv = self.conversation_controls_enabled();

        let mut search = node("TextField", ids::SEARCH);
        search.title = Some("Search".into());
        search.value = Some(self.search.clone());
        search.focused = focused(Focus::Search);

        let mut results = node("List", ids::RESULTS);
        results.children = self
            .results()
            .into_iter()
            .map(|c| {
                let mut row = node("Row", &ids::result_row(c.id));
                row.title = Some(c.name.to_owned());
                row.selected = self.open == Some(c);
                row
            })
            .collect();

        let mut message = node("TextField", ids::MESSAGE);
        message.title = Some("Message".into());
        message.value = Some(self.message.clone());
        message.enabled = conv;
        message.focused = focused(Focus::Message);

        let button = |id: &str, title: &str, f: Focus| {
            let mut b = node("Button", id);
            b.title = Some(title.to_owned());
            b.focused = focused(f);
            b
        };
        let mut send = button(ids::SEND, titles::SEND, Focus::Send);
        send.enabled = conv;

        let mut transcript = node("List", ids::TRANSCRIPT);
        transcript.children = self
            .transcript()
            .iter()
            .enumerate()
            .map(|(i, text)| {
                let mut row = node("Row", &ids::transcript_row(i));
                row.title = Some(text.clone());
                row
            })
            .collect();

        let mut password = node("TextField", ids::PASSWORD);
        password.subrole = Some("SecureTextField".into());
        password.title = Some("Password".into());
        password.secure = true;
        password.value = None;
        password.focused = focused(Focus::Password);

        let mut mute = node("CheckBox", ids::MUTE);
        mute.title = Some(titles::MUTE.into());
        mute.value = Some(if self.mute { "1" } else { "0" }.into());
        mute.focused = focused(Focus::Mute);

        let mut status = node("StaticText", ids::STATUS);
        status.value = Some(self.status.clone());

        let mut reaction = node("Group", ids::REACTION);
        reaction.children = (0..REACTION_CELLS)
            .map(|i| {
                let mut cell = node("Button", &ids::cell(i));
                let target = i == self.reaction.target;
                cell.title = Some(if target { titles::TARGET } else { "" }.to_owned());
                cell.enabled = target;
                cell
            })
            .collect();
        let mut reaction_count = node("StaticText", ids::REACTION_COUNT);
        reaction_count.value = Some(self.reaction.count.to_string());

        let mut window = node("Window", ids::WINDOW);
        window.title = Some(self.window_title());
        window.children = vec![
            search,
            results,
            message,
            send,
            transcript,
            button(ids::DELETE, titles::DELETE, Focus::Delete),
            button(ids::CANCEL, titles::CANCEL, Focus::Cancel),
            password,
            mute,
            status,
            reaction,
            reaction_count,
        ];

        let mut root = AxNode::new("Application");
        root.title = Some(WINDOW_TITLE.to_owned());
        root.children = vec![window];

        AxTree {
            app: AppId::from(APP_ID),
            // The model has no clock. Whoever hands the tree out stamps it.
            captured_unix_ms: 0,
            partial: false,
            pid: None,
            frontmost: self.frontmost,
            window_title: Some(self.window_title()),
            root,
            cuts: Vec::new(),
        }
    }

    /// The element `selector` addresses in the current tree.
    pub fn resolve(&self, selector: &Selector) -> Result<(Element, AxNode), ActError> {
        let tree = self.tree();
        let node = tree
            .root
            .find(selector)
            .ok_or_else(|| ActError::NotFound(selector.to_string()))?;
        let element = node
            .identifier
            .as_deref()
            .and_then(Element::from_identifier)
            .ok_or_else(|| ActError::Invalid(format!("{selector} is not actionable")))?;
        let mut shallow = node.clone();
        shallow.children.clear();
        Ok((element, shallow))
    }

    // ----- changing -----

    /// Runs `f` as one atomic edit: on error the model is restored, and the
    /// status line is restored when nothing else changed.
    fn edit(&mut self, f: impl FnOnce(&mut Self) -> Result<(), ActError>) -> Result<(), ActError> {
        let before = self.clone();
        if let Err(e) = f(self) {
            *self = before;
            return Err(e);
        }
        let mut probe = self.clone();
        probe.status.clone_from(&before.status);
        if probe == before {
            self.status = before.status;
        }
        Ok(())
    }

    fn fix_focus(&mut self) {
        if let Some(f) = self.focus {
            if !self.can_focus(f) {
                self.focus = Some(Focus::Search);
            }
        }
    }

    fn do_open(&mut self, contact: Contact, focus_message: bool) {
        if self.open != Some(contact) {
            self.message.clear();
            self.open = Some(contact);
        }
        if focus_message {
            self.focus = Some(Focus::Message);
        }
        self.status = format!("Opened conversation with {}", contact.name);
    }

    fn do_send(&mut self) {
        let Some(contact) = self.open else { return };
        if self.message.trim().is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.message);
        self.push_message(contact, text);
    }

    fn push_message(&mut self, contact: Contact, text: String) {
        self.transcripts[contact.index()].push(text.clone());
        self.sent.push(SentMessage {
            user_id: contact.id.to_owned(),
            text,
        });
        self.status = format!("Sent message to {}", contact.name);
    }

    fn do_close(&mut self) {
        if self.open.take().is_some() {
            self.message.clear();
            self.fix_focus();
            self.status = "Closed conversation".into();
        }
    }

    fn do_delete(&mut self) {
        if let Some(c) = self.open {
            if !self.transcripts[c.index()].is_empty() {
                self.transcripts[c.index()].clear();
                self.status = format!("Deleted transcript with {}", c.name);
            }
        }
    }

    fn do_set_text(&mut self, field: Focus, text: String) -> Result<(), ActError> {
        match field {
            Focus::Search => {
                self.search = text;
                let n = self.results().len();
                self.status = format!("{n} result{}", if n == 1 { "" } else { "s" });
            }
            Focus::Message => {
                if !self.can_focus(Focus::Message) {
                    return Err(ActError::Invalid(
                        "the message field is disabled: no conversation is open".into(),
                    ));
                }
                self.message = text;
                self.status = "Editing message".into();
            }
            Focus::Password => {
                self.password.0 = text;
                self.status = "Password edited".into();
            }
            other => {
                return Err(ActError::Invalid(format!(
                    "{} is not a text field",
                    other.identifier()
                )))
            }
        }
        Ok(())
    }

    fn text_of(&self, field: Focus) -> String {
        match field {
            Focus::Search => self.search.clone(),
            Focus::Message => self.message.clone(),
            Focus::Password => self.password.0.clone(),
            _ => String::new(),
        }
    }

    fn do_set_mute(&mut self, on: bool) {
        self.mute = on;
        self.status = if on { "Muted" } else { "Unmuted" }.into();
    }

    fn do_focus(&mut self, f: Focus) -> Result<(), ActError> {
        if !self.can_focus(f) {
            return Err(ActError::Invalid(format!(
                "{} is disabled: no conversation is open",
                f.identifier()
            )));
        }
        self.focus = Some(f);
        self.status = format!("Focused {}", f.identifier());
        Ok(())
    }

    fn do_activate(&mut self) {
        if !self.frontmost {
            self.frontmost = true;
            if self.focus.is_none() {
                self.focus = Some(Focus::Search);
            }
            self.status = "Activated".into();
        }
    }

    fn do_submit_search(&mut self) {
        if let [only] = self.results()[..] {
            self.do_open(only, true);
        }
    }

    fn do_press(&mut self, element: Element, node: &AxNode) -> Result<(), ActError> {
        if !node.enabled {
            return Err(ActError::Invalid(format!(
                "{} is disabled",
                node.identifier.as_deref().unwrap_or(&node.role)
            )));
        }
        match element {
            Element::ResultRow(c) => self.do_open(c, true),
            Element::Send => self.do_send(),
            Element::Delete => self.do_delete(),
            Element::Cancel => self.do_close(),
            Element::Mute => self.do_set_mute(!self.mute),
            Element::ReactionCell(i) if i == self.reaction.target => {
                self.reaction.hit();
                self.status = format!(
                    "Target hit {} time{}",
                    self.reaction.count,
                    if self.reaction.count == 1 { "" } else { "s" }
                );
            }
            other => return Err(ActError::Invalid(format!("{other:?} cannot be pressed"))),
        }
        Ok(())
    }

    // ----- public edits, used by the native window -----

    /// Sets the search text, as typing in the search field does.
    pub fn set_search(&mut self, text: &str) {
        let _ = self.edit(|m| m.do_set_text(Focus::Search, text.to_owned()));
    }

    /// Sets the message text. Fails when no conversation is open.
    pub fn set_message(&mut self, text: &str) -> Result<(), ActError> {
        self.edit(|m| m.do_set_text(Focus::Message, text.to_owned()))
    }

    /// Sets the password text. It is never readable afterwards.
    pub fn set_password(&mut self, text: &str) {
        let _ = self.edit(|m| m.do_set_text(Focus::Password, text.to_owned()));
    }

    /// Sets the Mute checkbox.
    pub fn set_mute(&mut self, on: bool) {
        let _ = self.edit(|m| {
            m.do_set_mute(on);
            Ok(())
        });
    }

    /// Opens the conversation with a contact and focuses the message field.
    pub fn open_conversation_with(&mut self, contact: Contact) {
        let _ = self.edit(|m| {
            m.do_open(contact, true);
            Ok(())
        });
    }

    /// `return` in the search field: opens the only result, if there is
    /// exactly one.
    pub fn submit_search(&mut self) {
        let _ = self.edit(|m| {
            m.do_submit_search();
            Ok(())
        });
    }

    /// The Send button, or `return` in the message field.
    pub fn send(&mut self) {
        let _ = self.edit(|m| {
            m.do_send();
            Ok(())
        });
    }

    /// The Delete button: clears the open conversation's transcript.
    pub fn delete_transcript(&mut self) {
        let _ = self.edit(|m| {
            m.do_delete();
            Ok(())
        });
    }

    /// The Cancel button, or `escape`: closes the conversation.
    pub fn close_conversation(&mut self) {
        let _ = self.edit(|m| {
            m.do_close();
            Ok(())
        });
    }

    /// Moves focus, as clicking into a control does.
    pub fn set_focus(&mut self, focus: Focus) -> Result<(), ActError> {
        self.edit(|m| m.do_focus(focus))
    }

    /// Records that the app became frontmost or stopped being frontmost,
    /// as the user switching apps does.
    pub fn set_frontmost(&mut self, frontmost: bool) {
        let _ = self.edit(|m| {
            if frontmost {
                m.do_activate();
            } else if m.frontmost {
                m.frontmost = false;
                m.status = "Deactivated".into();
            }
            Ok(())
        });
    }

    /// Index of the cell holding the reaction target, `0..9`.
    pub fn reaction_target(&self) -> usize {
        self.reaction.target
    }

    /// Number of targets hit since the last reset or reseed.
    pub fn reaction_count(&self) -> u64 {
        self.reaction.count
    }

    /// Resets the counter to 0 and places the target from `seed`. The same
    /// seed always gives the same sequence of target positions.
    pub fn set_reaction_seed(&mut self, seed: u64) {
        let _ = self.edit(|m| {
            m.do_reaction_seed(seed);
            Ok(())
        });
    }

    fn do_reaction_seed(&mut self, seed: u64) {
        self.reaction = Reaction::from_seed(seed);
        self.status = format!("Reaction grid seeded with {seed}");
    }

    /// Presses reaction cell `index`, as clicking it does. Only the target
    /// is enabled: any other cell is [`ActError::Invalid`].
    pub fn press_reaction_cell(&mut self, index: usize) -> Result<(), ActError> {
        self.edit(|m| {
            let (element, node) = m.resolve(&Selector::id(&ids::cell(index)))?;
            m.do_press(element, &node)
        })
    }

    /// Restores the initial state, the reaction grid at seed 0 included.
    pub fn reset(&mut self) {
        *self = FixtureModel::new();
    }

    /// Handles a URL, as the app's URL handler does.
    ///
    /// `reflexfixture://user?id=U3` opens that conversation and focuses the
    /// message field, `reflexfixture://reset` restores the initial state,
    /// `reflexfixture://reaction?seed=7` resets the reaction counter and
    /// places the target from that seed (missing or bad seed: 0), and
    /// any other `reflexfixture:` URL only brings the app forward. When
    /// `background` is true the app is not brought forward. A URL with
    /// another scheme is [`ActError::Unsupported`].
    pub fn open_url(&mut self, url: &str, background: bool) -> Result<(), ActError> {
        let rest = url
            .trim()
            .split_once(':')
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case(URL_SCHEME))
            .map(|(_, rest)| rest)
            .ok_or_else(|| ActError::Unsupported(format!("not a {URL_SCHEME} URL: {url}")))?;
        let rest = rest.strip_prefix("//").unwrap_or(rest);
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let path = path.trim_matches('/').to_ascii_lowercase();
        let param = |name: &str| {
            query
                .split('&')
                .filter_map(|kv| kv.split_once('='))
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_owned())
        };
        let user = param("id").and_then(|v| Contact::by_id(&v));
        // A missing or unparsable seed means seed 0.
        let seed = param("seed")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0);
        self.edit(|m| {
            match (path.as_str(), user) {
                // The initial state exactly, status `Ready` included.
                ("reset", _) => m.reset(),
                ("user", Some(c)) => {
                    m.do_open(c, true);
                }
                ("reaction", _) => m.do_reaction_seed(seed),
                _ => {}
            }
            // Opening a URL launches the app if it was not running.
            m.running = true;
            if !background {
                m.do_activate();
            }
            Ok(())
        })
    }

    /// Performs one action, as `InputSink::perform` does. See the crate
    /// README for the full behaviour of each variant.
    pub fn apply(
        &mut self,
        app: Option<&AppId>,
        action: &StepAction,
        background: bool,
        caps: Capabilities,
    ) -> Result<(), ActError> {
        if let Some(a) = app {
            if a.as_str() != APP_ID {
                return Err(ActError::Unsupported(format!(
                    "the fixture world only drives {APP_ID}, not {a}"
                )));
            }
        }
        if let StepAction::Scroll { direction, amount } = action {
            let dir = match direction {
                Direction::Up => "up",
                Direction::Down => "down",
                Direction::Left => "left",
                Direction::Right => "right",
            };
            self.status = format!("Scrolled {dir} {amount}");
            return Ok(());
        }
        self.edit(|m| m.apply_inner(action, background, caps))
    }

    fn apply_inner(
        &mut self,
        action: &StepAction,
        background: bool,
        caps: Capabilities,
    ) -> Result<(), ActError> {
        match action {
            StepAction::Press(chord) => {
                let chord: KeyChord = chord
                    .parse()
                    .map_err(|e| ActError::Invalid(format!("{e}")))?;
                self.press_key(&chord)
            }
            StepAction::Type(text) => {
                let field = self
                    .focus
                    .filter(|f| f.is_text_field())
                    .ok_or_else(|| ActError::NotFound("no focused text field".into()))?;
                if text.is_empty() {
                    return Ok(());
                }
                let mut value = self.text_of(field);
                value.push_str(text);
                self.do_set_text(field, value)
            }
            StepAction::Choose(label) => {
                let contact = self
                    .results()
                    .into_iter()
                    .find(|c| c.name.trim().eq_ignore_ascii_case(label.trim()))
                    .ok_or_else(|| ActError::NotFound(format!("no result titled {label:?}")))?;
                self.do_open(contact, true);
                Ok(())
            }
            StepAction::AxPress(sel) => {
                let (element, node) = self.resolve(sel)?;
                self.do_press(element, &node)
            }
            StepAction::AxFocus(sel) => {
                let (element, _) = self.resolve(sel)?;
                let f = element
                    .as_focus()
                    .ok_or_else(|| ActError::Invalid(format!("{sel} cannot take focus")))?;
                self.do_focus(f)
            }
            StepAction::AxSet { target, value } => {
                let (element, _) = self.resolve(target)?;
                match element {
                    Element::Mute => match value.trim() {
                        "0" => self.do_set_mute(false),
                        "1" => self.do_set_mute(true),
                        v => {
                            return Err(ActError::Invalid(format!("mute takes 0 or 1, not {v:?}")))
                        }
                    },
                    Element::Search | Element::Message | Element::Password => {
                        let f = element.as_focus().unwrap_or(Focus::Search);
                        self.do_set_text(f, value.clone())?;
                    }
                    other => {
                        return Err(ActError::Invalid(format!(
                            "{other:?} has no settable value"
                        )))
                    }
                }
                Ok(())
            }
            StepAction::Click(sel) => {
                if !caps.pixel {
                    return Err(ActError::Unsupported(
                        "pixel clicks need a vision backend; enable them with set_pixel_enabled"
                            .into(),
                    ));
                }
                let (element, node) = self.resolve(sel)?;
                match element.as_focus() {
                    // Clicking into a text field focuses it.
                    Some(f) if f.is_text_field() => self.do_focus(f),
                    _ => self.do_press(element, &node),
                }
            }
            StepAction::PointerClick { .. }
            | StepAction::Drag { .. }
            | StepAction::Stroke { .. } => Err(ActError::Unsupported(
                "pointer gestures need the pixel route".into(),
            )),
            StepAction::Open(url) => self.open_url(url, background),
            StepAction::Launch(name) => {
                check_app_name(name)?;
                self.running = true;
                self.do_activate();
                Ok(())
            }
            StepAction::Quit(name) => {
                check_app_name(name)?;
                // Quitting twice changes nothing but the status line, which
                // `edit` then restores, so the second quit is silent.
                self.reset();
                self.running = false;
                self.frontmost = false;
                self.focus = None;
                self.status = "Quit".into();
                Ok(())
            }
            StepAction::Call { name, args } => {
                if name != SEND_MESSAGE_CALL {
                    return Err(ActError::Unsupported(format!("no API call named {name}")));
                }
                if !caps.api {
                    return Err(ActError::Unsupported(format!("{name} is switched off")));
                }
                let user = args
                    .get(crate::ARG_USER_ID)
                    .ok_or_else(|| ActError::Invalid(format!("{name} needs user_id")))?;
                let text = args
                    .get(crate::ARG_TEXT)
                    .filter(|t| !t.trim().is_empty())
                    .ok_or_else(|| ActError::Invalid(format!("{name} needs a non-empty text")))?;
                let contact = Contact::by_id(user)
                    .ok_or_else(|| ActError::NotFound(format!("no user {user}")))?;
                self.do_open(contact, false);
                self.push_message(contact, text.clone());
                Ok(())
            }
            StepAction::Scroll { .. } => Ok(()),
        }
    }

    /// Handles one key chord sent to the app.
    fn press_key(&mut self, chord: &KeyChord) -> Result<(), ActError> {
        let m = chord.mods;
        let plain = !m.cmd && !m.ctrl && !m.alt;
        match chord.key.as_str() {
            "k" if m.cmd && !m.ctrl && !m.alt => return self.do_focus(Focus::Search),
            "return" if plain => match self.focus {
                Some(Focus::Search) => self.do_submit_search(),
                Some(Focus::Message) => self.do_send(),
                _ => {}
            },
            "escape" if plain => self.do_close(),
            "tab" if plain => self.cycle_focus(!m.shift),
            "delete" if plain => {
                if let Some(f) = self.focus.filter(|f| f.is_text_field()) {
                    let mut v = self.text_of(f);
                    if v.pop().is_some() {
                        self.do_set_text(f, v)?;
                    }
                }
            }
            "space" if plain => match self.focus {
                Some(f) if f.is_text_field() => {
                    let mut v = self.text_of(f);
                    v.push(' ');
                    self.do_set_text(f, v)?;
                }
                Some(f) => {
                    let (element, node) = self.resolve(&Selector::id(f.identifier()))?;
                    self.do_press(element, &node)?;
                }
                None => {}
            },
            key if plain && key.chars().count() == 1 => {
                if let Some(f) = self.focus.filter(|f| f.is_text_field()) {
                    let mut v = self.text_of(f);
                    if m.shift {
                        v.extend(key.chars().flat_map(char::to_uppercase));
                    } else {
                        v.push_str(key);
                    }
                    self.do_set_text(f, v)?;
                }
            }
            // A valid chord the fixture has no binding for does nothing.
            _ => {}
        }
        Ok(())
    }

    fn cycle_focus(&mut self, forward: bool) {
        let order: Vec<Focus> = Focus::ORDER
            .iter()
            .copied()
            .filter(|f| self.can_focus(*f))
            .collect();
        let n = order.len();
        let next = match self.focus.and_then(|f| order.iter().position(|o| *o == f)) {
            None => order[0],
            Some(i) if forward => order[(i + 1) % n],
            Some(i) => order[(i + n - 1) % n],
        };
        self.focus = Some(next);
        self.status = format!("Focused {}", next.identifier());
    }
}

fn check_app_name(name: &str) -> Result<(), ActError> {
    let n = name.trim();
    if n.eq_ignore_ascii_case(APP_ID) || n.eq_ignore_ascii_case(BUNDLE_ID) {
        Ok(())
    } else {
        Err(ActError::Unsupported(format!(
            "the fixture world only knows the app {APP_ID}, not {n}"
        )))
    }
}
