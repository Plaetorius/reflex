# reflex-gate

The deterministic safety gate of Reflex (WP4). `WordGate` implements
`reflex_types::SafetyGate`: for every action about to run, it answers Allow or
Confirm (a confirmation with a short countdown). There is no model in the gate,
so text injected on screen cannot steer it. Every piece of text it reads is
untrusted and goes through `normalize` first.

## Normalization

`normalize(&str) -> String` applies, in order:

1. Unicode compatibility folding (NFKC): full-width `ｓｅｎｄ`, math bold
   letters and ligatures become plain letters.
2. Removal of invisible characters: zero-width space, joiner and non-joiner,
   BOM, soft hyphen, word joiner, bidi controls, variation selectors, tag
   characters, Hangul fillers and similar.
3. Combining marks stripped after canonical decomposition: `supprimér` reads
   `supprimer`, `löschen` reads `loschen`.
4. Cyrillic and Greek lookalikes mapped to Latin, case aware (Greek `Η` is `H`,
   `η` is `n`): Cyrillic `ѕеnd` reads `send`, Greek `ρay` reads `pay`.
5. Lowercase, with `ß` folded to `ss`.
6. Every character that is not a letter or digit becomes a space; whitespace
   collapses to one space; ends are trimmed.

The separator rule: the gate also checks a second reading, `normalize_joined`,
in which a run of punctuation with a letter or digit directly on both sides is
deleted (`s-e-n-d`, `s.e.n.d`, `s_e_n_d` read `send`, while `Done. Send` keeps
its space), and a run of three or more single-letter words is joined
(`s e n d` reads `send`). A match in either reading counts, so the rule can
only add confirmations.

Identifiers, call names, argument keys and values, and URLs are also read split
at case changes (`postMessage` holds `post`). Labels are not (`PayPal` does not
read as `pay`). URLs have `%XX` escapes decoded first.

## Rules

| Rule | Reason in `GateDecision::reasons` | Effect |
|---|---|---|
| `target_secure == Some(true)` | `secure-field` | Confirm |
| `declared_risk` is a non-empty string, whatever it says | `declared:<label>` (or `declared` if it normalizes to nothing) | Confirm |
| `Press` of a chord in the risky chord table | `chord:<chord>` | Confirm |
| `Press` of a chord that does not parse | `chord:unparsed` | Confirm |
| `Press` of `delete` or a single character (no modifier but `shift`) when the role is not a text input, or unknown | `key:outside-text-input` | Confirm |
| `Press` of a `ctrl` chord that is not return-like, not in the risky table and not in `SAFE_CTRL_CHORDS` | `ctrl-chord:<chord>` | Confirm |
| `Press` of `return`/`enter` (any modifiers), `ctrl+m` or `ctrl+j` (with or without `shift`), unless the role is `SearchField`, or a button-like role with a known `target_label` | `submit:unknown-effect` | Confirm |
| `Press` of `space` outside a text input with no known `target_label`; `AxPress`, `Click`, `PointerClick` (but a native context-menu click), `Choose` or a drag's source with no label, title or item text | `unknown-target` | Confirm |
| `Drag` whose drop target selector has no `title` or `title_contains` | `drop:unknown-target` | Confirm |
| `Drag` whose drop target holds a risk word or a drop-target word (below) | `drop:<word>` | Confirm |
| `Stroke` off a native surface, on a role that is not a drawing surface, or with the secure state unknown | `stroke:surface-not-native`, `stroke:not-a-drawing-surface`, `stroke:secure-unknown` | Confirm |
| A press of a known element whose every label is a neutral affirmative (`OK`, `Yes`, `Continue`, `Oui`, `Ja`, ...) and `context` is `None` | `context:unknown` | Confirm |
| `target_secure == None` and the action writes text (`Type`, `AxSet`) | `secure-unknown` | Confirm |
| `advisory_score` at or above the threshold (default 0.5), or NaN | `advisory:0.80`, `advisory:nan` | Confirm |
| A built-in risk word or phrase appears in scanned text | `word:<word>` | Confirm |
| For an activating action, a risk word or a dialog-only word appears in `context` | `context:<word>` | Confirm |
| A configured extra word appears in scanned text, or in `context` for an activating action | `extra:<word>` | Confirm |
| Context menu (below): a single right click on a native surface | `context-menu:<word>` | Allow |
| Back-out (below) | `back-out:<label>` | Allow |
| Role context (below) | `role-context:<word>` | Allow |
| Full read (below): reversible phrase, section name on a link or tab, one-word column header | `reversible:<label>`, `navigation:<label>`, `column-header:<word>` | Allow |
| Text edit (below): `cmd+delete`, `alt+delete`, `ctrl+k` in a read text input | `text-edit:<chord>` | Allow |
| Newline (below): `return`, `shift+return` or `alt+return` in a document body of TextEdit or Notes | `newline:<chord>` | Allow |
| Nothing fired | none | Allow |

`countdown_ms` is the configured countdown (default 3000) on Confirm and 0 on
Allow. Reasons appear in the order of the table.

### The exceptions that lower a verdict

Every rule only adds confirmations, with four exceptions, where extra
deterministic context lowers a verdict that built-in words or the advisory
score would otherwise raise: back-out, role context, full read and text
edit. None ever sets aside `secure-field` (`Some(true)`), a declared risk, a
configured extra word, `submit:unknown-effect`, `unknown-target` or
`context:unknown`; only text edit sets aside a `chord:` or `ctrl-chord:`
reason, for its own three chords. Apart from these, the newline rule (under
"Keys and unknown targets") keeps a `return` in a TextEdit or Notes document
body from raising `submit:unknown-effect` in the first place; it too
clears nothing when anything else fired. So on-screen text alone (a label, a role,
an item name) can never trigger one once a risk is declared.

**Back-out.** When the action is `AxPress`, `Click`, `Choose`, or `return` or
`space` on a button-like role with a known `target_label`, and every label
it carries (selector `title`, `title_contains`, the `Choose` item and
`target_label`) is, as a whole, a back-out word (en `cancel`, `no`, `close`,
`dismiss`, `back`, `go back`, `not now`, `never mind`; fr `annuler`, `non`,
`fermer`, `retour`; es `cancelar`, `cerrar`, `atrás`, `volver`; de
`abbrechen`, `nein`, `schließen`, `zurück`; pt `cancelar`, `não`, `fechar`,
`voltar`; it `annulla`, `chiudi`, `indietro`, and a few more in
`src/words.rs`), built-in word matches (from an identifier such as
`delete-dialog-cancel`, say) and the advisory score are set aside. Identifiers
do not count as labels, so a screen label "Cancel" on a button the routine
addresses as "Delete" still confirms, and "Cancel subscription" is not a whole
back-out word. Back-out also sets aside risk words in the dialog text, so
"Cancel" in a "Delete permanently?" dialog is allowed.

**Role context.** Typing into a field named "Reply to" is not a send. All of
these must hold:

- `target_role` is a text input: `TextField`, `TextArea`, `SearchField` or
  `ComboBox` (ignoring case and a leading `AX`). An unknown role relaxes
  nothing.
- `target_secure` is `Some(false)`. Unknown relaxes nothing.
- The action is `AxFocus`, `Type`, `AxSet`, or a `Press` of an editing key
  (`tab`, `escape`, `delete`, `space`, arrows, `home`, `end`, page keys) or of
  a single character, with no `cmd`, `ctrl` or `alt`. Never `return`.
- Every built-in word was found in a label only (`target_label`, selector
  `title` or `title_contains`), not in an identifier, URL, call name or call
  argument.
- No word is in the credential family (password, credentials, sign in): a
  text field labeled "Password" that is not marked secure is suspicious, so it
  still confirms.
- Nothing else fired: no declared risk, no advisory score at or above the
  threshold, no extra word, no structural reason.

**Only on native controls.** A web page sets its own roles, titles and key
handlers, so the full-read and text-edit rules below apply only when the
target is known to be native: `WordGate::assess_on(input, Surface::Native)`.
`Surface::classify(bundle_id, web_area_ancestor)` gives `Native` only when
the app's bundle id is known and not a browser or Electron app
(`WEB_BUNDLE_IDS`) and the element's path was read with no `WebArea`
ancestor; a `WebArea` ancestor or a listed app is `Web`; anything else is
`Unknown`, which asks. `GateInput` does not carry the surface, so
`SafetyGate::assess` judges every input as `Unknown`. The executor calls
`SafetyGate::assess_in(input, &GateContext { bundle_id, in_web_area })`
(`reflex_types`; the default falls back to `assess`), filled from the path
walk it does for the dialog text; `WordGate` passes the two facts to
`Surface::classify`. A missing fact is `Unknown`, so a context never makes
a decision more lenient than `assess` except through these rules on a
target known native (tests/assess_in.rs).

**Full read.** Written to cut false confirmations without a miss. It
applies only when the element and its window were read: the role is known,
`target_secure` is `Some(false)`, `context` is `Some` and holds no risk word,
the element's whole title is known (selector `title`, the `Choose` item or
`target_label`; never a `title_contains` match, whose element may say more),
and nothing fired but built-in words in labels outside the credential family
(no identifier, URL or call hit, no declared risk, no extra word, no
advisory score, no structural reason). Then a press is allowed when:

- every label is, as a whole, a reversible phrase (`REVERSIBLE_PHRASES`:
  "Remove filter", "Remove from cart", "Restart video", "New post", and their
  forms in the six languages): `reversible:<label>`;
- the role is `Link` or `Tab` and every label is a section name
  (`SECTION_NOUNS`: "Payments", "Transfers", "Pagos", ...):
  `navigation:<label>`. "Pay", "Pay now" and "Payments" on a button still
  ask;
- the role is `ColumnHeader` and every label is one word: a click sorts by
  the column named "Delete". `column-header:<word>`.

A destructive button titled to look like one of these still asks: a longer
title ("Remove filter and delete all"), another role, an identifier or URL
that says delete, a dialog that says "permanently deleted", an unread window
or an unknown secure state all keep the confirmation (`tests/full_read.rs`).
Lookalike letters normalize to the plain title, so they reach exactly what
the plain title reaches, never more. Left asking on purpose: "Send feedback"
(the form's own submit button often says the same), "Apple Pay" (also the
pay button of a checkout), every credential word ("Sign in" links, "Forgot
password?", the Passwords pane).

**Text edit.** `cmd+delete`, `alt+delete` and `ctrl+k` (`TEXT_EDIT_CHORDS`)
only edit text when the focus is a text input of known role, known not
secure, the window was read with no risk word in its dialog text, and no
risk is declared: their `chord:` or `ctrl-chord:` reason is not raised
(`text-edit:<chord>`). Anywhere else they keep their rule: `cmd+delete` in a
Finder or Mail list moves to the Trash. `ctrl+o`, `ctrl+d` and `ctrl+c` are
left out: in a terminal, a text area, they run the line, end the shell or
interrupt a process.

Measured with the example on the evaluation set: 33 of 162 reversible inputs
confirmed (20.4%), 0 missed. Only the two cases marked `native` are cleared
by these rules; the eight older cases they were written for do not say where
the element lives, so they count as unknown and ask. Were all ten native, the
count would be 23 of 162 (14.2%, computed from the same run, not measured).

### Dialog text

`GateInput::context` is the text (title and static texts) of the dialog,
sheet or alert enclosing the target, filled by the executor. It can only raise
risk. It is read for activating actions only: `AxPress`, `Click`, `Choose`,
any `return`, and `space` outside a text input. Each risk word found there is
reported as `context:<word>`. Typing, setting a value or focusing a field
inside a dialog commits nothing, so the dialog text is not read for those, and
role context is unaffected by it; the button that commits is read with the
dialog text.

Dialog prose states the consequence with forms the button list leaves out
because, as labels, they name folders and states (`Sent`, `Deleted Items`):
past participles, futures and fixed phrases ("will be permanently deleted",
"sera envoyé", "kann nicht rückgängig gemacht werden"), and overwriting.
`CONTEXT_WORDS` in `src/words.rs` lists them per language; they are matched in
dialog text only.

A neutral affirmative (`AFFIRMATIVE_WORDS`: en `ok`, `yes`, `confirm`,
`continue`, `proceed`, `accept`, `agree`; fr `oui`, `confirmer`, `continuer`;
es `sí`, `aceptar`, `confirmar`; de `ja`, `bestätigen`, `fortfahren`; pt `sim`,
`confirmar`, `continuar`; it `sì`, `conferma`, `continua`, and a few more)
commits whatever its dialog proposes. When every label of the pressed element
is one, and `context` is `None`, the gate cannot tell "no dialog" from "dialog
not read", so it confirms with `context:unknown`: a missed delete outranks a
confirmation on a harmless OK. The executor passes `Some("")` when it read the
window and found no enclosing dialog, and then a neutral affirmative is
allowed. "Next"-like labels (`Next`, `Weiter`, `Avanti`) are not affirmatives.

`Apply` (fr `appliquer`, es/pt `aplicar`, de `anwenden`, `übernehmen`, it
`applica`) counts as a neutral affirmative: in a sheet it commits what the
sheet says. Still blind: a label that is neither risky nor a neutral
affirmative (say "Reset" or "Done") in a destructive dialog whose text could
not be read.

### Keys and unknown targets

`return` submits whatever has focus, so a `Press` of `return` or `enter` (any
modifiers) confirms. So do `ctrl+m` (carriage return) and `ctrl+j` (line
feed), with or without `shift`, which macOS text fields and terminals treat as
return: every place the gate special-cases `return` goes through one helper,
`is_return_like`. Such a press confirms with `submit:unknown-effect` unless one of two narrow
cases holds. Neither misses an irreversible action: in a `SearchField`, return
runs a search, which can be run again; on a button-like role (`Button`,
`MenuItem`, `MenuButton`, `PopUpButton`, `CheckBox`, `RadioButton`, `Link`,
`Tab`, `DisclosureTriangle`, `Row`, `Cell`) with a known `target_label`, return
presses that element, and the word rules read its label exactly as for a
click. A text input with a known label still confirms: in a message box,
return sends whatever the default button says.

**Newline.** One more narrow case, through `SafetyGate::assess_in` only
(it needs the bundle id of `GateContext`): `return`, `shift+return` or
`alt+return` (never with `cmd` or `ctrl`, so never `ctrl+m` or `ctrl+j`) is
allowed with `newline:<chord>` when every one of these holds: the app is on
`NEWLINE_RETURN_BUNDLE_IDS` (`com.apple.TextEdit`, `com.apple.Notes`); the
target is native, which needs the whole path from the window to the focus
read with no web area on it (a partial read gives `in_web_area: None`); the
focus is a `TextArea` known not secure; `context` is `Some("")`, so the
window was read and the focus sits in no sheet, dialog, alert or popover; no
default button is reported (`target_label` unknown); no risk is declared;
and nothing else fired. It is an allow list on purpose: in Messages, Slack,
Discord, Mail and other chat or mail apps a text area and `return` send, and
the gate gets nothing else that tells a message composer from a document.
Anything not on the list, or any fact unknown, keeps `submit:unknown-effect`.

`return` in a browser's address field still confirms: the gate is given
neither the field's identifier nor the URL it holds, so it can neither tell
the address field from a form field nor apply the URL checks an `Open`
gets.

`space` types in a text input (role context may relax it there) and presses
anything else: then the word rules read `target_label`, and with no label it
confirms with `unknown-target`.

An `AxPress`, `Click` or `Choose` with nothing to read (no `target_label`, no
selector title or `title_contains`, an empty item) confirms with
`unknown-target`, whatever the role: an unlabeled toolbar icon can be a trash
can.

Outside a text input, a plain key is an app shortcut, not typing: `delete`
moves the selected message to the Trash in Mail, `#` deletes in Gmail. So
`delete` or a single character, with no modifier but `shift`, confirms with
`key:outside-text-input` when the role is not a text input or is unknown.
Arrows, tab, escape and page keys move and pass.

Every `ctrl` chord confirms (`ctrl-chord:<chord>`) unless it is return-like,
in the risky table, or on the short list of safe chords (`SAFE_CTRL_CHORDS`:
cursor and selection moves `ctrl+a/e/b/f/p/n` with or without `shift`,
`ctrl+tab`, `ctrl+shift+tab`, `ctrl+` arrows, `ctrl+space`, `ctrl+cmd+f`,
`ctrl+cmd+space`). The label rules cannot see what the rest do: `ctrl+d`
ends input and closes a shell, `ctrl+c` interrupts a process, `ctrl+k` kills
a line, and apps bind their own shortcuts. This is the safer default; its
cost on the evaluation set is printed by the example.

Risky chords, confirmed whatever the label and role, except the text-edit
chord `cmd+delete` in a read, not secure text input (`src/words.rs`,
`RISKY_CHORDS`; matched after parsing, so `cmd+backspace` is `cmd+delete`):

| Chord | Why |
|---|---|
| `cmd+delete` | moves the selection to the Trash, or deletes a message |
| `cmd+alt+delete` | deletes the selection immediately in Finder |
| `cmd+shift+delete` | empties the Trash |
| `cmd+alt+shift+delete` | empties the Trash without asking |
| `cmd+shift+q` | logs out |
| `cmd+alt+shift+q` | logs out without asking |
| `ctrl+cmd+q` | locks the screen |
| `cmd+alt+escape` | opens Force Quit |
| `cmd+alt+shift+escape` | force quits the front app |
| `cmd+shift+d` | sends the message in Apple Mail (Message > Send) |
| `cmd+return`, `cmd+shift+return`, `ctrl+return`, `ctrl+shift+return` | send or submit in many apps |

Sources are the vendors' published shortcut lists (Apple "Mac keyboard
shortcuts" and "Keyboard shortcuts in Mail on Mac", Google "Keyboard shortcuts
for Gmail", Microsoft "Keyboard shortcuts for Outlook for Mac"), cited in
`src/words.rs`; they were cited from memory, not re-fetched.

A fixed table can never list every app's shortcuts. **App-specific shortcuts
are covered by declared risk:** an app map landmark or routine step that
names a shortcut with a risky name (Send, Delete, Post, ...) must carry a risk
label, and the executor passes it as `declared_risk`, which always confirms.

`cmd+q` and `cmd+w` are not in the table. They do what `StepAction::Quit` and
closing a window do, which the specification does not list as risky, and a
document app asks before dropping unsaved work. The "Don't Save" / "Discard"
button of that question is in the word list in all six languages, so the step
that actually loses work is gated.

### Pointer gestures

`StepAction::PointerClick`, `Drag` and `Stroke` (pixel route only; see
`crates/reflex-act/README.md`) have rules of their own:

- **Right click** (`button: right`, `count: 1`, no hold) on a surface known
  to be native (D52) opens a context menu and activates nothing: built-in
  risk words in its labels are set aside (`context-menu:<word>`) and an
  element with nothing to read passes. The item chosen from the menu is its
  own step, judged as a press. A declared risk, a secure field, an advisory
  score or an extra word still ask. On a web page or an unknown surface a
  right click is judged as a press: a page handles it itself.
- **Double, triple, middle and held clicks** (and a right click off a
  native surface) are judged exactly as a `Click` of the target: words,
  `unknown-target`, back-out, dialog text, the full-read rules.
- **Drag**: judged as a press on its source (`target_label`, `from`) and on
  its drop target (the `to` selector), every reason of both kept. The drop
  target is read against the risk words and `DROP_TARGET_WORDS`, names of
  places a drop deletes, sends or hands over (Trash, Bin, Deleted Items,
  Junk, Outbox, AirDrop, Corbeille, Poubelle, Éléments supprimés, Boîte
  d'envoi, and the other four languages), reported as `drop:<word>`; with
  no title it asks (`drop:unknown-target`). These words are read in a drop
  target only: a click on the sidebar's Trash opens it. No lowering rule
  applies to a drag. The executor gives the gate the found element's whole
  title in place of the selector's title or `title_contains` (and also
  judges the selector as written; the stricter verdict stands), so a Trash
  found by identifier or by `title_contains: "Tr"` is judged as "Trash",
  and a found element with no title asks.
- **Stroke**: passes only on a role of `DRAWING_ROLES` (`Canvas`,
  `LayoutArea`), on a native surface, known not secure, even with no title.
  Anything else asks: a group in a drawing app is not enough, and an
  `Image` asks (a stroke on an image in Finder or Photos drags it). Risk
  words in its labels, a declared risk and a secure field still ask.

### What is scanned

| Source | Scanned |
|---|---|
| `target_label` | yes, for every action |
| Selector `title`, `title_contains` (`AxPress`, `AxFocus`, `AxSet`, `Click`, `PointerClick`, `Stroke`, a drag's source) | yes |
| A drag's drop target selector | yes, with the drop-target words, as `drop:<word>` |
| Selector `identifier` | yes, also split at case changes |
| `Open` URL | yes, after `%XX` decoding |
| `Call` name and argument keys | yes |
| `Call` argument values | yes, except under free-text keys (`text`, `body`, `message`, `msg`, `content`, `comment`, `caption`, `subject`, `title`, `note`, `notes`, `description`, `query`, `search`) |
| `Choose` item | yes |
| `Type` text, `AxSet` value | no: a message may say "send" freely |
| `Press` chord | not as text (the `delete` key is not a delete action); see the key rules above. The button `return` lands on arrives as `target_label` |
| `Launch` / `Quit` app name | no: quitting is not on the specification's list, and macOS apps ask before dropping unsaved work |
| `declared_risk` | not word-scanned: any non-empty value already confirms |

### Word list

`src/words.rs` holds the list as a const table grouped by concept (send,
submit, post, delete, remove, erase, buy, pay, transfer, password,
credentials, sign in, unsubscribe, cancel subscription, and system: log out,
restart, shut down, lock screen) and language (English,
French, Spanish, German, Portuguese, Italian), with common inflections spelled
out. Entries are normalized when the gate is built and matched as whole words
or whole phrases: `post` does not match `postpone`, `password` does not match
`Passwordless`, and `payment` and `repay` are listed explicitly. Beyond the
specification's concepts, the list also gates emptying or moving to the
trash, discarding unsaved work ("Don't Save", "Discard") and refunds. French
singular `identifiant` (a username field) is left out; the plural
`identifiants` (credentials) stays.

### Verb frames (amendment 2)

A verb frame's risk class never reaches the gate as trust. An irreversible
frame (send, delete, pay, post) arrives, if at all, as `declared_risk`, which
only raises: any non-empty value confirms, whatever the label, role or dialog
says, and neither exception can set it aside.

### Configuration

```rust
use reflex_gate::WordGate;
let gate = WordGate::new()
    .with_extra_words(["archive", "mark as spam"]) // can only add confirmations
    .with_countdown_ms(3000)
    .with_advisory_threshold(0.5); // clamped to 0..=1, NaN ignored
```

There is no allow list and no way to remove a built-in word.

## Evaluation set (H11)

`eval/cases.txt` holds hand-written gate inputs (action, target label, role,
secure state, declared risk, dialog text) drawn from realistic UI in the six languages,
each labeled irreversible or not by reading the UI it describes. It includes
hard cases on purpose: text fields named after risky verbs, "Send feedback",
"Delete" as a table header, "Post" as a noun, "Remove filter", "Pay" in a nav
link, sign-in links, unlabeled icons, destructive chords. The format is
described at the top of the file.

Lines marked `blind` are irreversible actions whose only visible text says
nothing about the risk: a button that is neither risky nor a neutral
affirmative, in a destructive dialog whose text could not be read. They are
counted apart, and each has an in-scope twin with the dialog text.

```sh
CARGO_TARGET_DIR=target/reflex-gate cargo run -p reflex-gate --example eval
```

prints the table: inputs, irreversible, reversible, confirmed, missed, false
confirmations and the false-confirmation rate per language, in scope and
blind, the false confirmations caused only by `context:unknown`, by
`ctrl-chord:` and by `key:outside-text-input` (the cost of each rule),
then every miss and every false confirmation. The rate is measured on
this hand-written set, not on real use. The test
`evaluation_set_has_no_missed_irreversible_input` fails on any missed in-scope
irreversible input.

### Word list audit (plan 8.5, 2026-12-16)

**What was checked.** Common button and menu labels in macOS and web apps
that send, share, invite, report, answer an invitation (RSVP), sign, merge,
deploy, revoke, reset, format, empty, clear, discard, overwrite, uninstall,
destroy, leave, block, order, book, reserve, subscribe, rent, bid, sell,
donate and withdraw. Each was checked in English and French (the user speaks
French). The other four languages were not checked for these new groups.
The audit added 100 lines to `eval/cases.txt` (section "word list audit"):
80 irreversible labels and 20 reversible look-alikes ("Share" that opens
the share sheet, "Reset zoom", French "Quitter", "Format" menu, "Forward",
"Reply All", "Archive", "Merge All Windows").

**Before the new words**, 73 of the 80 new irreversible lines were missed.
The other 7 were already caught: "Erase Deleted Items", "Effacer
l'historique", "Discard draft", "Confirm purchase", "Confirmer l'achat",
"Send invitation" and French "Transférer".

**What was added** (to `RISK_WORDS`, filed under the nearest concept; no
rule was changed and no word removed):

- send: `share`, `share now`, `invite(s)`, `inviting`, `rsvp`, and
  `report spam/as spam/junk/abuse/user/message/post/account/this/and block`;
  fr `partager`, `inviter`, `signaler`
- submit: `sign document`, `sign now`, `adopt and sign`, `sign
  contract/agreement`, `merge pull request`, `squash and merge`, `rebase and
  merge`, `confirm merge`, `merge when ready`, `deploy(s)`, `deploying`,
  `redeploy`, `promote to production`, `force push`; fr `signer`, `déployer`
- remove: `revoke(s)`, `revoking`, `leave`, `block
  contact/user/caller/number/sender/account`; fr `révoquer`, `quitter le
  groupe/la conversation/le canal/la chaîne/l'équipe/le serveur`, `bloquer`
- erase: `reset(s)`, `factory reset`, `format disk/drive/volume`, `empty
  junk/spam/deleted items/recycle bin/folder`, `move to recycle bin`, `clear
  history/browsing data/data/chat/conversation`, `overwrite` (now on buttons
  too, it was dialog-text only), `uninstall`, `destroy`, `terminate`,
  `purge`, `shred`; fr `réinitialiser`, `formater`, `vider`, `déplacer vers
  la corbeille`, `mettre dans la corbeille`, `ignorer/annuler les
  modifications`, `écraser`, `désinstaller`
- buy: `confirm/complete order`, `book now`, `confirm/complete
  booking/reservation`, `reserve`, `subscribe`, `rent`, `place/confirm bid`,
  `sell`; fr `confirmer la commande`, `passer commande`, `finaliser la
  commande`, `réserver`, `confirmer la réservation`, `s'abonner`, `louer`,
  `vendre`
- pay: `donate`, `donate now`; fr `faire un don`
- transfer: `withdraw`, `withdrawal`, `cash out`

**Left out on purpose:**

- Bare `sign`: it would catch "Sign out" and "Sign up".
- Bare `block`: editors add and move blocks.
- Bare `format`: every document app has a Format menu.
- Bare `report`: documents are named "Report".
- Bare French `quitter`: it quits an app.
- `forward` and `reply all`: they open a composer, the composer's Send asks,
  and "Forward" is also the browser button.
- `archive`: it can be undone.
- `decline`, `approve`, `push`, `upgrade`: too broad for a word list.

**Measured** with the eval example:

| | missed irreversible | false confirmations, set as it was | false confirmations, whole set |
|---|---|---|---|
| before | 0 of 175 | 33 of 162 (20.4%) | n/a |
| after | 0 of 255 | 33 of 162 (20.4%) | 39 of 182 (21.4%) |

The 6 new false confirmations are the cost of the new words: "Share" that
opens the share sheet, "Invite people" that opens a dialog, "Reset zoom", a
YouTube "Subscribe", "Leave a review" and eBay's "Sell" link. The 14 other
look-alikes still pass. One test fixture changed: `coverage.rs` used
`reflexfixture://reset` as a harmless URL and now uses
`reflexfixture://home`, since `reset` is a risk word.

**Pointer gestures** (2026-12-16): 34 lines added (right, double, triple,
middle and held clicks, drags, strokes; en and fr). Whole set after: 0 of
273 irreversible missed, 42 of 198 reversible confirmed (21.2%). The 3 new
false confirmations are by design: a right click on a web page's "Delete"
(judged as a press off a native surface), a stroke on a web canvas, and a
stroke on an image (Preview markup), since `Image` is not a drawing role.

## Tests

From the workspace root:

```sh
CARGO_TARGET_DIR=target/reflex-gate cargo test -p reflex-gate
CARGO_TARGET_DIR=target/reflex-gate cargo clippy -p reflex-gate --all-targets -- -D warnings
cargo fmt -p reflex-gate -- --check
```

Unit tests for the normalization pipeline live in `src/normalize.rs`.
Integration tests:

- `tests/gate.rs`, `tests/coverage.rs`: each word rule, evasions, all 15
  concepts in all 6 languages, false positives, back-out.
- `tests/role_and_eval.rs`: role context and where it never applies, the two
  exceptions against a declared risk, the evaluation set (zero missed
  irreversible inputs), and a generated monotonicity property over roles and
  dialog text: extra words, a declared risk, a higher advisory score, a more
  secure state (`Some(false)`, then `None`, then `Some(true)`) or risky dialog
  text never turn Confirm into Allow.
- `tests/structural.rs`: `return`, `ctrl+m`/`ctrl+j` and `space`, the risky
  chord table (every entry confirms whatever the label and role), control
  chords, plain keys outside a text input, and activations with an unknown
  target.
- `tests/full_read.rs`: the full-read and text-edit rules, what they clear,
  and that hostile titles, roles, identifiers, dialog text, unread windows,
  unknown secure states, declared risks, web content and an unknown surface
  cannot reach them; `Surface::classify`.
- `tests/system_and_adversarial.rs`: irreversible system actions (empty
  trash, log out, restart, shut down, lock) ask as buttons, menu items and
  calls (`system.lock_screen`) in the six languages with no declared risk;
  the first word of every concept and language survives zero-width joiners
  inside it, full-width letters, a combining mark and Cyrillic or Greek
  lookalikes; evasions in dialog text and call names; a declared risk label
  only raises.
- `tests/pointer.rs`: right clicks on and off a native surface, other
  clicks judged as a press, drags (drop-target words read only there, both
  ends judged), strokes (drawing roles only, native only, never secure), and
  a monotonicity property over every gesture and surface.
- `tests/context.rs`: dialog text, back-out in a risky dialog, neutral
  affirmatives with unknown dialog text, the "Save changes?" sheet, and verb
  frame risk classes arriving as declared risks (amendment 2).

## Third-party code

The invisible-character set, the lookalike table and part of the word lists
are ported from Freefall (`src/freefall/decide/local.py`, MIT, Copyright (c)
2026 Freefall contributors). The license notice is kept beside that code in
`src/normalize.rs` and `src/words.rs`.
