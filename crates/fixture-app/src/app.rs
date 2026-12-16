//! The AppKit window. Every user action goes through `FixtureModel`, then the
//! views are updated from the model, so the window and the headless world
//! follow the same rules.

use fixture_app::{ids, titles, FixtureModel, Focus, CONTACTS, REACTION_CELLS};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSBackingStoreType, NSButton, NSControl, NSControlStateValueOff, NSControlStateValueOn,
    NSControlTextEditingDelegate, NSLayoutAttribute, NSMenu, NSMenuItem, NSResponder,
    NSSecureTextField, NSStackView, NSTextField, NSTextFieldDelegate, NSTextView,
    NSUserInterfaceLayoutOrientation, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{
    ns_string, MainThreadMarker, NSArray, NSBundle, NSEdgeInsets, NSNotification, NSObject,
    NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL,
};
use std::cell::{OnceCell, RefCell};

/// Width of the text fields, in points.
const FIELD_WIDTH: f64 = 360.0;

/// The views the delegate updates.
struct Ui {
    window: Retained<NSWindow>,
    search: Retained<NSTextField>,
    results: Retained<NSStackView>,
    message: Retained<NSTextField>,
    send: Retained<NSButton>,
    transcript: Retained<NSStackView>,
    delete: Retained<NSButton>,
    cancel: Retained<NSButton>,
    password: Retained<NSSecureTextField>,
    mute: Retained<NSButton>,
    status: Retained<NSTextField>,
    cells: Vec<Retained<NSButton>>,
    reaction_count: Retained<NSTextField>,
}

#[derive(Default)]
struct Ivars {
    model: RefCell<FixtureModel>,
    ui: OnceCell<Ui>,
}

define_class!(
    // SAFETY:
    // - NSObject has no subclassing requirements.
    // - `AppDelegate` does not implement `Drop`.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct AppDelegate;

    /// Target-action methods of the controls and menu items.
    impl AppDelegate {
        // SAFETY (all methods in this block): the selector takes one object
        // argument (the sender) and returns void, which matches the Rust
        // signature.
        #[unsafe(method(sendPressed:))]
        fn send_pressed(&self, _sender: Option<&AnyObject>) {
            self.change(FixtureModel::send);
        }

        #[unsafe(method(deletePressed:))]
        fn delete_pressed(&self, _sender: Option<&AnyObject>) {
            self.change(FixtureModel::delete_transcript);
        }

        #[unsafe(method(cancelPressed:))]
        fn cancel_pressed(&self, _sender: Option<&AnyObject>) {
            self.change(FixtureModel::close_conversation);
        }

        #[unsafe(method(muteToggled:))]
        fn mute_toggled(&self, sender: Option<&AnyObject>) {
            let on = sender
                .and_then(|s| s.downcast_ref::<NSButton>())
                .is_some_and(|b| b.state() == NSControlStateValueOn);
            self.change(|m| m.set_mute(on));
        }

        #[unsafe(method(rowPressed:))]
        fn row_pressed(&self, sender: Option<&AnyObject>) {
            let tag = sender
                .and_then(|s| s.downcast_ref::<NSControl>())
                .map(|c| c.tag());
            if let Some(contact) = tag
                .and_then(|t| usize::try_from(t).ok())
                .and_then(|i| CONTACTS.get(i))
            {
                let contact = *contact;
                self.change(|m| m.open_conversation_with(contact));
            }
        }

        #[unsafe(method(cellPressed:))]
        fn cell_pressed(&self, sender: Option<&AnyObject>) {
            let tag = sender
                .and_then(|s| s.downcast_ref::<NSControl>())
                .map(|c| c.tag());
            if let Some(index) = tag.and_then(|t| usize::try_from(t).ok()) {
                self.change(|m| {
                    // A disabled cell cannot be clicked; the model rejects it
                    // anyway.
                    let _ = m.press_reaction_cell(index);
                });
            }
        }

        #[unsafe(method(focusSearch:))]
        fn focus_search(&self, _sender: Option<&AnyObject>) {
            self.change(|m| {
                let _ = m.set_focus(Focus::Search);
            });
            // Focus the field even when the model already had it there: the
            // user may have clicked elsewhere since.
            self.focus_view(Focus::Search);
        }
    }

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for AppDelegate {}

    // SAFETY: NSApplicationDelegate has no safety requirements, and each
    // method below has the signature the protocol declares.
    unsafe impl NSApplicationDelegate for AppDelegate {
        // The window is built before launch finishes, so it is in the
        // accessibility tree from the first moment anyone can see the app,
        // and a URL delivered during launch finds it.
        #[unsafe(method(applicationWillFinishLaunching:))]
        fn will_finish_launching(&self, _notification: &NSNotification) {
            self.build();
        }

        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _application: &NSApplication, urls: &NSArray<NSURL>) {
            for url in urls.iter() {
                let Some(text) = url.absoluteString() else {
                    continue;
                };
                let text = text.to_string();
                // `background = true`: a deep link never activates the
                // native app, whoever sent it.
                self.change(|m| {
                    let _ = m.open_url(&text, true);
                });
            }
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate_after_last_window_closed(&self, _sender: &NSApplication) -> bool {
            true
        }
    }

    // SAFETY: NSControlTextEditingDelegate has no safety requirements, and
    // each method below has the signature the protocol declares.
    unsafe impl NSControlTextEditingDelegate for AppDelegate {
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, notification: &NSNotification) {
            let Some(object) = notification.object() else {
                return;
            };
            let Some(control) = object.downcast_ref::<NSControl>() else {
                return;
            };
            let value = control.stringValue();
            match identifier_of(control).as_str() {
                ids::SEARCH => {
                    let text = value.to_string();
                    self.change(|m| m.set_search(&text));
                }
                ids::MESSAGE => {
                    let text = value.to_string();
                    self.change(|m| {
                        let _ = m.set_message(&text);
                    });
                }
                ids::PASSWORD => {
                    // The password text never leaves AppKit: the model only
                    // learns how long it is, through a mask of that length.
                    let mask = "*".repeat(value.length());
                    self.change(|m| m.set_password(&mask));
                }
                _ => {}
            }
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, control: &NSControl, _text_view: &NSTextView, command: Sel) -> Bool {
            let id = identifier_of(control);
            if command == sel!(insertNewline:) {
                match id.as_str() {
                    ids::SEARCH => self.change(FixtureModel::submit_search),
                    ids::MESSAGE => self.change(FixtureModel::send),
                    _ => return Bool::NO,
                }
                Bool::YES
            } else if command == sel!(cancelOperation:) {
                self.change(FixtureModel::close_conversation);
                Bool::YES
            } else {
                Bool::NO
            }
        }
    }

    // SAFETY: NSTextFieldDelegate has no safety requirements.
    unsafe impl NSTextFieldDelegate for AppDelegate {}
);

/// The accessibility identifier of a view, or an empty string.
fn identifier_of(view: &NSView) -> String {
    view.accessibilityIdentifier()
        .map(|s| s.to_string())
        .unwrap_or_default()
}

fn label(text: &str, mtm: MainThreadMarker) -> Retained<NSTextField> {
    NSTextField::labelWithString(&NSString::from_str(text), mtm)
}

fn fixed_width(view: &NSView, width: f64) {
    view.widthAnchor()
        .constraintEqualToConstant(width)
        .setActive(true);
}

fn vertical_stack(views: &[&NSView], mtm: MainThreadMarker) -> Retained<NSStackView> {
    let stack = NSStackView::stackViewWithViews(&NSArray::from_slice(views), mtm);
    stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    stack.setAlignment(NSLayoutAttribute::Leading);
    stack.setSpacing(6.0);
    stack
}

fn horizontal_stack(views: &[&NSView], mtm: MainThreadMarker) -> Retained<NSStackView> {
    let stack = NSStackView::stackViewWithViews(&NSArray::from_slice(views), mtm);
    stack.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    stack.setSpacing(8.0);
    stack
}

/// A stack exposed to accessibility as a List with this identifier.
fn list(id: &str, mtm: MainThreadMarker) -> Retained<NSStackView> {
    let stack = vertical_stack(&[], mtm);
    stack.setSpacing(2.0);
    stack.setAccessibilityElement(true);
    stack.setAccessibilityRole(Some(ns_string!("AXList")));
    stack.setAccessibilityIdentifier(Some(&NSString::from_str(id)));
    fixed_width(&stack, FIELD_WIDTH);
    stack
}

fn clear_stack(stack: &NSStackView) {
    for view in stack.arrangedSubviews().iter() {
        view.removeFromSuperview();
    }
}

impl AppDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars::default());
        // SAFETY: NSObject's `init` takes no arguments and returns an
        // initialized object, which matches this call.
        unsafe { msg_send![super(this), init] }
    }

    /// This delegate as a plain object, for target-action wiring.
    fn as_target(&self) -> &AnyObject {
        self.as_ref()
    }

    /// A button whose action is `action` on this delegate.
    fn button(&self, title: &str, action: Sel, id: &str) -> Retained<NSButton> {
        // SAFETY: the target is this delegate, which `run` keeps alive for
        // the life of the app, and `action` names a method defined on it in
        // `define_class!` that takes one object argument.
        let b = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(self.as_target()),
                Some(action),
                self.mtm(),
            )
        };
        b.setAccessibilityIdentifier(Some(&NSString::from_str(id)));
        b
    }

    fn text_field(&self, id: &str, title: &str) -> Retained<NSTextField> {
        let f = NSTextField::textFieldWithString(ns_string!(""), self.mtm());
        f.setPlaceholderString(Some(&NSString::from_str(title)));
        f.setAccessibilityIdentifier(Some(&NSString::from_str(id)));
        f.setAccessibilityTitle(Some(&NSString::from_str(title)));
        // SAFETY: this delegate implements NSTextFieldDelegate and outlives
        // the field (see `run`); the field only keeps a weak reference.
        unsafe { f.setDelegate(Some(ProtocolObject::from_ref(self))) };
        fixed_width(&f, FIELD_WIDTH);
        f
    }

    fn build(&self) {
        let mtm = self.mtm();
        let app = NSApplication::sharedApplication(mtm);
        // A bundle is a regular app through its Info.plist. Only a bare
        // binary (`cargo run`) needs the policy set, to get a Dock icon and
        // menu bar. Setting it never activates the app.
        if NSBundle::mainBundle().bundleIdentifier().is_none() {
            app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        }
        self.build_menu(&app);

        let search = self.text_field(ids::SEARCH, "Search");
        let message = self.text_field(ids::MESSAGE, "Message");

        let password = NSSecureTextField::new(mtm);
        password.setPlaceholderString(Some(ns_string!("Password")));
        password.setAccessibilityIdentifier(Some(&NSString::from_str(ids::PASSWORD)));
        password.setAccessibilityTitle(Some(ns_string!("Password")));
        // SAFETY: as in `text_field`.
        unsafe { password.setDelegate(Some(ProtocolObject::from_ref(self))) };
        fixed_width(&password, FIELD_WIDTH);

        let send = self.button(titles::SEND, sel!(sendPressed:), ids::SEND);
        let delete = self.button(titles::DELETE, sel!(deletePressed:), ids::DELETE);
        let cancel = self.button(titles::CANCEL, sel!(cancelPressed:), ids::CANCEL);
        // Escape anywhere in the window presses Cancel.
        cancel.setKeyEquivalent(ns_string!("\u{1b}"));

        // SAFETY: as in `button`.
        let mute = unsafe {
            NSButton::checkboxWithTitle_target_action(
                &NSString::from_str(titles::MUTE),
                Some(self.as_target()),
                Some(sel!(muteToggled:)),
                mtm,
            )
        };
        mute.setAccessibilityIdentifier(Some(&NSString::from_str(ids::MUTE)));

        let status = label("Ready", mtm);
        status.setAccessibilityIdentifier(Some(&NSString::from_str(ids::STATUS)));

        let results = list(ids::RESULTS, mtm);
        let transcript = list(ids::TRANSCRIPT, mtm);

        let cells: Vec<Retained<NSButton>> = (0..REACTION_CELLS)
            .map(|i| {
                let cell = self.button("", sel!(cellPressed:), &ids::cell(i));
                cell.setTag(i as isize);
                fixed_width(&cell, 90.0);
                cell
            })
            .collect();
        let grid_rows: Vec<Retained<NSStackView>> = cells
            .chunks(3)
            .map(|row| {
                let views: Vec<&NSView> = row.iter().map(|b| -> &NSView { b }).collect();
                horizontal_stack(&views, mtm)
            })
            .collect();
        let grid_views: Vec<&NSView> = grid_rows.iter().map(|r| -> &NSView { r }).collect();
        let grid = vertical_stack(&grid_views, mtm);
        // The grid is one accessibility Group; the row stacks inside are
        // ignored, so the nine cells are its direct children.
        grid.setAccessibilityElement(true);
        grid.setAccessibilityRole(Some(ns_string!("AXGroup")));
        grid.setAccessibilityIdentifier(Some(&NSString::from_str(ids::REACTION)));
        let reaction_count = label("0", mtm);
        reaction_count.setAccessibilityIdentifier(Some(&NSString::from_str(ids::REACTION_COUNT)));

        let buttons = horizontal_stack(&[&send, &delete, &cancel], mtm);
        let root = vertical_stack(
            &[
                &label("Search", mtm),
                &search,
                &results,
                &label("Conversation", mtm),
                &message,
                &buttons,
                &transcript,
                &label("Settings", mtm),
                &password,
                &mute,
                &status,
                &label("Reaction", mtm),
                &grid,
                &reaction_count,
            ],
            mtm,
        );
        root.setSpacing(8.0);
        root.setEdgeInsets(NSEdgeInsets {
            top: 16.0,
            left: 16.0,
            bottom: 16.0,
            right: 16.0,
        });

        // SAFETY: `setReleasedWhenClosed(false)` is called right after, as
        // required when a window is created outside a window controller.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 680.0)),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: see above; the window is owned by `Ui` for the app's life.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setAccessibilityIdentifier(Some(&NSString::from_str(ids::WINDOW)));
        window.setContentView(Some(&root));
        window.center();

        let ui = Ui {
            window,
            search,
            results,
            message,
            send,
            transcript,
            delete,
            cancel,
            password,
            mute,
            status,
            cells,
            reaction_count,
        };
        if self.ivars().ui.set(ui).is_err() {
            return;
        }
        let model = self.ivars().model.borrow().clone();
        self.render(&model, true);
        if let Some(ui) = self.ivars().ui.get() {
            // The app never activates itself. The window is put on screen
            // behind other windows and made the app's key window, which
            // changes neither the active app nor the front app: the
            // accessibility tree then reports it as the focused window, with
            // the search field focused, even while the app is in the
            // background. Whoever activates the app (a click, `open`
            // without `-g`) brings the window forward.
            ui.window.orderBack(None);
            ui.window.makeKeyWindow();
        }
        if let Some(f) = model.focus() {
            self.focus_view(f);
        }
    }

    fn build_menu(&self, app: &NSApplication) {
        let mtm = self.mtm();
        let item = |title: &str, action: Sel, key: &str| {
            // SAFETY: `action` is a valid selector; items without a target
            // send it along the responder chain, which ignores it when
            // nothing responds.
            unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(action),
                    &NSString::from_str(key),
                )
            }
        };
        let bar = NSMenu::new(mtm);

        let app_menu = NSMenu::new(mtm);
        app_menu.addItem(&item("Quit Fixture", sel!(terminate:), "q"));
        let app_item = NSMenuItem::new(mtm);
        app_item.setSubmenu(Some(&app_menu));
        bar.addItem(&app_item);

        let edit = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("Edit"));
        for (title, action, key) in [
            ("Undo", sel!(undo:), "z"),
            ("Cut", sel!(cut:), "x"),
            ("Copy", sel!(copy:), "c"),
            ("Paste", sel!(paste:), "v"),
            ("Select All", sel!(selectAll:), "a"),
        ] {
            edit.addItem(&item(title, action, key));
        }
        let find = item("Search", sel!(focusSearch:), "k");
        // SAFETY: the target is this delegate, alive for the app's life, and
        // it implements `focusSearch:`.
        unsafe { find.setTarget(Some(self.as_target())) };
        edit.addItem(&find);
        let edit_item = NSMenuItem::new(mtm);
        edit_item.setSubmenu(Some(&edit));
        bar.addItem(&edit_item);

        app.setMainMenu(Some(&bar));
    }

    /// Applies `edit` to the model, then updates the views.
    fn change(&self, edit: impl FnOnce(&mut FixtureModel)) {
        let before = self.ivars().model.borrow().clone();
        edit(&mut self.ivars().model.borrow_mut());
        // No borrow is held while AppKit runs, in case it calls back.
        let after = self.ivars().model.borrow().clone();
        self.render(&after, false);
        if after.focus() != before.focus() {
            if let Some(f) = after.focus() {
                self.focus_view(f);
            }
        }
    }

    fn focus_view(&self, focus: Focus) {
        let Some(ui) = self.ivars().ui.get() else {
            return;
        };
        let view: &NSResponder = match focus {
            Focus::Search => ui.search.as_ref(),
            Focus::Message => ui.message.as_ref(),
            Focus::Send => ui.send.as_ref(),
            Focus::Delete => ui.delete.as_ref(),
            Focus::Cancel => ui.cancel.as_ref(),
            Focus::Password => ui.password.as_ref(),
            Focus::Mute => ui.mute.as_ref(),
        };
        ui.window.makeFirstResponder(Some(view));
    }

    /// Makes the views show `m`. Lists are rebuilt when they differ from
    /// what is shown, or always when `force` is set.
    fn render(&self, m: &FixtureModel, force: bool) {
        let Some(ui) = self.ivars().ui.get() else {
            return;
        };
        trace(m);
        ui.window.setTitle(&NSString::from_str(&m.window_title()));
        set_text(&ui.search, m.search());
        set_text(&ui.message, m.message());
        let conv = m.conversation_controls_enabled();
        ui.message.setEnabled(conv);
        ui.send.setEnabled(conv);
        if !m.has_password() && ui.password.stringValue().length() > 0 {
            ui.password.setStringValue(ns_string!(""));
        }
        ui.mute.setState(if m.muted() {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        ui.status.setStringValue(&NSString::from_str(m.status()));
        for (i, cell) in ui.cells.iter().enumerate() {
            let target = i == m.reaction_target();
            let title = if target { titles::TARGET } else { "" };
            cell.setTitle(&NSString::from_str(title));
            cell.setEnabled(target);
        }
        ui.reaction_count
            .setStringValue(&NSString::from_str(&m.reaction_count().to_string()));

        let shown: Vec<String> = ui
            .results
            .arrangedSubviews()
            .iter()
            .map(|v| identifier_of(&v))
            .collect();
        let wanted: Vec<String> = m.results().iter().map(|c| ids::result_row(c.id)).collect();
        if force || shown != wanted {
            clear_stack(&ui.results);
            for c in m.results() {
                let row = self.button(c.name, sel!(rowPressed:), &ids::result_row(c.id));
                let index = CONTACTS.iter().position(|x| *x == c).unwrap_or(0);
                row.setTag(index as isize);
                row.setAccessibilityRole(Some(ns_string!("AXRow")));
                row.setAccessibilityTitle(Some(&NSString::from_str(c.name)));
                ui.results.addArrangedSubview(&row);
            }
        }
        for view in ui.results.arrangedSubviews().iter() {
            let id = identifier_of(&view);
            let open = m.open_conversation().map(|c| ids::result_row(c.id));
            view.setAccessibilitySelected(open.as_deref() == Some(id.as_str()));
        }

        let shown: Vec<String> = ui
            .transcript
            .arrangedSubviews()
            .iter()
            .map(|v| {
                v.accessibilityTitle()
                    .map(|t| t.to_string())
                    .unwrap_or_default()
            })
            .collect();
        if force || shown != m.transcript() {
            clear_stack(&ui.transcript);
            for (i, text) in m.transcript().iter().enumerate() {
                let row = label(text, self.mtm());
                row.setAccessibilityRole(Some(ns_string!("AXRow")));
                row.setAccessibilityTitle(Some(&NSString::from_str(text)));
                row.setAccessibilityIdentifier(Some(&NSString::from_str(&ids::transcript_row(i))));
                ui.transcript.addArrangedSubview(&row);
            }
        }
    }
}

/// Sets a field's text only when it differs, so the cursor is not reset
/// while the user types.
fn set_text(field: &NSTextField, text: &str) {
    if field.stringValue().to_string() != text {
        field.setStringValue(&NSString::from_str(text));
    }
}

/// Environment variable naming a file the app appends its visible state to
/// after every change: window title, status line, transcript length,
/// reaction target cell and reaction count, one
/// tab-separated line each time. Lets a test without accessibility
/// permission check the window follows the model. The password is never
/// written.
pub const TRACE_ENV: &str = "REFLEX_FIXTURE_TRACE";

fn trace(m: &FixtureModel) {
    use std::io::Write;
    let Some(path) = std::env::var_os(TRACE_ENV) else {
        return;
    };
    let line = format!(
        "{}\t{}\t{}\t{}\t{}\n",
        m.window_title(),
        m.status(),
        m.transcript().len(),
        m.reaction_target(),
        m.reaction_count()
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Runs the app until it quits.
pub fn run() {
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("fixture-app must start on the main thread");
        std::process::exit(1);
    };
    let app = NSApplication::sharedApplication(mtm);
    // Kept alive until `run` returns, which is the life of the app: the
    // application, the controls and the menu only hold weak references.
    let delegate = AppDelegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
    drop(delegate);
}
