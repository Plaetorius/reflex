//! The command-line face of the `reflex` binary.

use crate::config::{Config, StartMode};
use crate::confirm::{StdinLines, TerminalConfirmer};
use crate::events::{Status, UiEvent};
use crate::session::{describe_action, Parts, Session, StoreLoader};
use crate::setup::{self, DiskLoader, FixtureLoader, Pin};
use crate::{doctor, fallback, paths};
use fixture_app::FixtureWorld;
use reflex_types::{ActionRecord, AppId, ExecMode, Recorder, RequestRecord};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Usage text.
pub const USAGE: &str = "\
reflex: a computer-use agent for macOS. Dry run is the default.

Usage: reflex [options] <command>

Commands:
  run \"<request>\"   run one typed request
  repl              typed requests, one per line, until end of input
  routes            what was loaded: counts, skipped files and why
  apps              installed apps and their bundle ids
  doctor            permissions, fallback key (never shown), routine pick, spend,
                    speech, files
  log failures [-n N] [--text]
                    the last N failed real requests (default 20); the
                    request text only with --text
  log report [--text]
                    outcomes: real vs dry run, typed vs spoken, the
                    routines that fail most; unmatched texts only with --text
  confirms list     the confirmations answered yes once and remembered
  confirms forget \"<routine id>\"
                    ask again for that routine's steps
  confirms clear    ask again for every one
  phrases list      learned phrases: routine, successes, failures, origin
  phrases forget \"<phrase>\"
                    forget one learned phrase
  phrases export [--out <path>]
                    the phrases that may ship (D39), and the ones held back
                    and why; writes the file only with --out, sends nothing
  recordings path   where kept presses are (config keep_audio: true)
  recordings count  how many presses are kept
  recordings clear  delete them (says how many first)
  menus <app>       read the app's menu bar now and store its routines: counts,
                    skipped items and why, time taken (the app must run)
  menus forget <app>
                    forget the routines read from the app's menus
  serve             the engine for the menu-bar app: JSON lines on stdin and
                    stdout (see the README). Reflex.app starts it
  help              this text

Options:
  --real                 deliver real input (default: dry run, nothing is sent)
  --dry                  force dry run, whatever config.yaml says
  --target mac|fixture   act on this Mac (default) or on the headless fixture
                         world in memory (no real app is touched)
  --pin APP=PID          only this process counts as APP (live tests, rule 11)
  --pin-bundle APP=PATH  launches and links for APP use this .app copy
  --all                  with `routes`: also list generated \"open\" and menu
                         routines
  --out PATH             with `phrases export`: write the phrase file there
  --text                 with `log`: also show the request texts (local only)
  --no-speech            with `serve`: never start the speech helper (no
                         microphone, no hands-free; typed requests work)
  --no-learn             with `run`: nothing is learned or remembered (no
                         learned phrase, learner off whatever learn.enabled
                         says, no exemplar, no remembered yes); the request
                         log is still written
  --model-output-file PATH
                         with `run` only: keep the planner's raw output and
                         write it after the request to PATH as JSON
                         ({\"turns\": [...], \"truncated\": false}); a new file,
                         mode 0600, never over an existing file or through
                         a link; nothing of it goes to stdout or the logs
  --planner-thinking off|default
                         with `run` only: whether the planner's model thinks
                         before it writes, for this run (default: the
                         config's fallback.planner_thinking, off)
  --pixel-route          with `run` only: the pixel route is on for this run
                         (pointer gestures and the pixel click; default:
                         the config's pixel_route, off); never for `serve`
  --allow-socket-real    with `serve`: a request from the engine socket that
                         asks for real input gets it (default: every request
                         from the socket is a dry run)
";

/// Where requests act.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// This Mac.
    Mac,
    /// The headless fixture world, in memory.
    Fixture,
}

/// Parsed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// `--real`.
    pub real: bool,
    /// `--dry`.
    pub dry: bool,
    /// `--target`.
    pub target: Target,
    /// `--pin` and `--pin-bundle`.
    pub pins: Vec<Pin>,
    /// `--all`.
    pub all: bool,
    /// `--out`.
    pub out: Option<PathBuf>,
    /// `--text`.
    pub text: bool,
    /// `--no-speech`: `serve` never starts the speech helper.
    pub no_speech: bool,
    /// `--no-learn`: `run` learns and remembers nothing (see
    /// [`crate::session::Parts::no_learn`]).
    pub no_learn: bool,
    /// `--allow-socket-real`: a request from the engine socket may ask for
    /// real input (see [`crate::socket`]).
    pub allow_socket_real: bool,
    /// `--model-output-file`: `run` keeps the planner's raw output and
    /// writes it there after the request ([`write_model_output`]).
    pub model_output_file: Option<PathBuf>,
    /// `--planner-thinking`: `run` overrides `fallback.planner_thinking`.
    pub planner_thinking: Option<crate::config::PlannerThinking>,
    /// `--pixel-route`: `run` has the pixel route on for this run, whatever
    /// `pixel_route` says. Never for `serve`.
    pub pixel_route: bool,
    /// The command and its arguments.
    pub command: Vec<String>,
}

/// Parses the arguments after the program name.
pub fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        real: false,
        dry: false,
        target: if cfg!(target_os = "macos") {
            Target::Mac
        } else {
            Target::Fixture
        },
        pins: Vec::new(),
        all: false,
        out: None,
        text: false,
        no_speech: false,
        no_learn: false,
        allow_socket_real: false,
        model_output_file: None,
        planner_thinking: None,
        pixel_route: false,
        command: Vec::new(),
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if !o.command.is_empty() && !a.starts_with("--") {
            o.command.push(a.clone());
            continue;
        }
        match a.as_str() {
            "--real" => o.real = true,
            "--dry" => o.dry = true,
            "--all" => o.all = true,
            "--text" => o.text = true,
            "--no-speech" => o.no_speech = true,
            "--no-learn" => o.no_learn = true,
            "--pixel-route" => o.pixel_route = true,
            "--allow-socket-real" => o.allow_socket_real = true,
            "--out" => {
                o.out = Some(PathBuf::from(it.next().ok_or("--out needs a path")?));
            }
            "--model-output-file" => {
                o.model_output_file = Some(PathBuf::from(
                    it.next().ok_or("--model-output-file needs a path")?,
                ));
            }
            "--planner-thinking" => {
                let v = it.next().map(String::as_str).unwrap_or("");
                o.planner_thinking = Some(crate::config::PlannerThinking::parse(v).ok_or(
                    format!("--planner-thinking takes off or default, not {v:?}"),
                )?);
            }
            "--target" => {
                o.target = match it.next().map(String::as_str) {
                    Some("mac") => Target::Mac,
                    Some("fixture") => Target::Fixture,
                    other => return Err(format!("--target takes mac or fixture, not {other:?}")),
                }
            }
            "--pin" | "--pin-bundle" => {
                let v = it.next().ok_or(format!("{a} needs APP=VALUE"))?;
                let (app, value) = v.split_once('=').ok_or(format!("{a} needs APP=VALUE"))?;
                o.pins.push(if a == "--pin" {
                    Pin::Process(
                        app.to_owned(),
                        value
                            .parse()
                            .map_err(|_| format!("bad process id {value:?}"))?,
                    )
                } else {
                    Pin::Bundle(app.to_owned(), PathBuf::from(value))
                });
            }
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ => o.command.push(a.clone()),
        }
    }
    if o.real && o.dry {
        return Err("--real and --dry exclude each other".into());
    }
    if o.model_output_file.is_some() && o.command.first().map(String::as_str) != Some("run") {
        return Err("--model-output-file is for `run` only".into());
    }
    if o.planner_thinking.is_some() && o.command.first().map(String::as_str) != Some("run") {
        return Err("--planner-thinking is for `run` only".into());
    }
    if o.pixel_route && o.command.first().map(String::as_str) != Some("run") {
        return Err("--pixel-route is for `run` only".into());
    }
    Ok(o)
}

/// The mode of the app (`serve`): `--dry` wins, then `--real`, then the
/// configuration (real by default, D42).
pub fn mode_for(o: &Options, config: &Config) -> ExecMode {
    if o.dry {
        ExecMode::DryRun
    } else if o.real || config.start_mode == StartMode::Real {
        ExecMode::Drive
    } else {
        ExecMode::DryRun
    }
}

/// The mode of a one-shot command (`run`): dry unless `--real` is given.
/// The configuration does not count here, so a script never sends input
/// by accident (D42).
pub fn one_shot_mode(o: &Options) -> ExecMode {
    if o.real && !o.dry {
        ExecMode::Drive
    } else {
        ExecMode::DryRun
    }
}

/// Whether `cmd` must hold the engine lock ([`crate::lock`]): `serve` on
/// this Mac (it may switch to real input at any time), `run` and `repl`
/// with `--real` on this Mac. A dry run and the fixture target need none.
pub fn needs_lock(o: &Options, cmd: &str) -> bool {
    if o.target == Target::Fixture {
        return false;
    }
    match cmd {
        "serve" => true,
        "run" | "repl" => one_shot_mode(o) == ExecMode::Drive,
        _ => false,
    }
}

/// Takes the engine lock in `dir` when `cmd` needs it. `Err`: the line
/// for the user and the exit code.
pub fn engine_lock(
    o: &Options,
    cmd: &str,
    dir: Option<&std::path::Path>,
) -> Result<Option<crate::lock::EngineLock>, (String, i32)> {
    if !needs_lock(o, cmd) {
        return Ok(None);
    }
    let Some(dir) = dir else {
        return Err(("engine lock: no support folder (HOME is not set)".into(), 1));
    };
    match crate::lock::acquire(dir) {
        Ok(l) => Ok(Some(l)),
        Err(e @ crate::lock::LockError::Held(_)) => {
            Err((e.line(), crate::lock::EXIT_ALREADY_RUNNING))
        }
        Err(e) => Err((e.line(), 1)),
    }
}

/// Reads the configuration, creating it on first run. A broken file is
/// reported and the defaults are used.
pub fn load_config() -> Config {
    let Some(path) = paths::config_file() else {
        return Config::default();
    };
    match Config::load_or_create(&path) {
        Ok((c, created)) => {
            if created {
                eprintln!("note: created {} with the defaults", path.display());
            }
            c
        }
        Err(e) => {
            // A settings file that cannot be read may have said "dry" or
            // "keep no text": fall back to the careful values, not the
            // defaults.
            eprintln!(
                "warning: {e}; using the defaults, in dry run and without request text in the log"
            );
            Config {
                log_text: false,
                keep_audio: false,
                start_mode: StartMode::Dry,
                ..Config::default()
            }
        }
    }
}

/// The store database on this Mac: `reflex.sqlite` in the support folder.
pub fn db_path() -> Option<PathBuf> {
    paths::support_dir().map(|d| d.join("reflex.sqlite"))
}

/// The loader for a target.
pub fn loader_for(target: Target) -> Result<Arc<dyn StoreLoader>, String> {
    Ok(match target {
        Target::Fixture => Arc::new(FixtureLoader::new()?),
        Target::Mac => Arc::new(DiskLoader::new(
            db_path(),
            paths::support_dir().map(|d| reflex_store::UserFiles::in_dir(&d)),
            setup::installed_apps(),
        )?),
    })
}

/// How the app opens its log: hashed request text when the environment
/// asks for it, and one action record per action in `actions.jsonl`
/// (plan v2 section 12: the seven clocks per action). `reflex-log` writes
/// no typed text, no `AxSet` value and no free-text call argument into an
/// action record, and keeps every file at mode 0600; with `log_text: false`
/// [`crate::record::for_logs`] also drops the request text first. With
/// hashing on, action records go through
/// [`crate::record::for_request_log`]: no text but the clocks and kinds.
pub fn log_options() -> reflex_log::LogOptions {
    reflex_log::LogOptions {
        record_actions: true,
        ..reflex_log::LogOptions::from_env()
    }
}

/// The request log. A fixture run is not logged: it is not a real request.
pub fn recorder_for(target: Target) -> Arc<dyn Recorder> {
    if target == Target::Fixture {
        return Arc::new(reflex_act::MemoryRecorder::new());
    }
    let options = log_options();
    match paths::log_file().map(|p| reflex_log::RequestLog::open(p, options)) {
        Some(Ok(log)) => crate::record::for_request_log(Arc::new(log), options.hash_requests),
        Some(Err(e)) => {
            eprintln!("warning: request log unavailable ({e}); requests are not logged");
            Arc::new(reflex_act::MemoryRecorder::new())
        }
        None => Arc::new(reflex_act::MemoryRecorder::new()),
    }
}

/// Prints each request record as it is written, then passes it on; keeps
/// the gate rules behind each confirmation that was not given, and counts
/// the pointer gestures tried and delivered.
struct PrintingRecorder(
    Arc<dyn Recorder>,
    Arc<std::sync::Mutex<Vec<String>>>,
    Arc<std::sync::Mutex<Gestures>>,
);

/// Pointer gestures (`pointer_click`, `drag`, `stroke`) in one run: how
/// many steps tried one and how many were delivered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Gestures {
    /// Steps whose action was a pointer gesture.
    pub tried: usize,
    /// Those that were delivered (the record says ok).
    pub delivered: usize,
}

impl Gestures {
    /// Counts one action record.
    pub fn count(&mut self, record: &ActionRecord) {
        if record.action.is_pointer_gesture() && !record.skipped {
            self.tried += 1;
            if record.ok {
                self.delivered += 1;
            }
        }
    }
}

impl Recorder for PrintingRecorder {
    fn record(&self, record: &ActionRecord) {
        if let Ok(mut asked) = self.1.lock() {
            for rule in refused_rules(record.gate.as_ref(), record.confirmation.as_ref()) {
                if !asked.contains(&rule) {
                    asked.push(rule);
                }
            }
        }
        if let Ok(mut g) = self.2.lock() {
            g.count(record);
        }
        self.0.record(record);
    }

    fn record_request(&self, r: &RequestRecord) {
        println!("{}", record_line(r));
        self.0.record_request(r);
    }
}

/// A gate reason's rule id: the part before its first `:` (`submit` of
/// `submit:unknown-effect`, `word` of `word:<the word>`), so no text of the
/// screen or the request is ever printed with it.
pub fn rule_id(reason: &str) -> String {
    reason
        .split(':')
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect()
}

/// The rule ids of a gate decision whose confirmation was not given.
fn refused_rules(
    gate: Option<&reflex_types::GateDecision>,
    confirmation: Option<&reflex_types::ConfirmationRecord>,
) -> Vec<String> {
    match (gate, confirmation) {
        (Some(g), Some(c)) if !c.approved => g.reasons.iter().map(|r| rule_id(r)).collect(),
        _ => Vec::new(),
    }
}

/// The line `reflex run` prints when a confirmation was asked and not
/// given: the rules that asked, by id only. `None` when none was refused.
pub fn asked_line(rules: &[String]) -> Option<String> {
    (!rules.is_empty()).then(|| format!("not confirmed, asked by rule: {}", rules.join(" ")))
}

/// The line `reflex run` prints about pointer gestures: whether one was
/// delivered, with the counts. Printed when the pixel route is on for the
/// run (`pixel_on`) or a gesture was tried; `None` otherwise.
pub fn gesture_line(g: Gestures, pixel_on: bool) -> Option<String> {
    (pixel_on || g.tried > 0).then(|| {
        format!(
            "pointer gesture delivered: {} (tried {}, delivered {}, pixel route {})",
            if g.delivered > 0 { "yes" } else { "no" },
            g.tried,
            g.delivered,
            if pixel_on { "on" } else { "off" }
        )
    })
}

/// One line for a request record.
pub fn record_line(r: &RequestRecord) -> String {
    format!(
        "record: tier {:?}, routine {}, route {}, time-to-done {}, ok {}",
        r.tier,
        r.routine.as_ref().map(|x| x.as_str()).unwrap_or("-"),
        r.route.as_deref().unwrap_or("-"),
        r.time_to_done_ms()
            .map(|ms| format!("{ms} ms"))
            .unwrap_or_else(|| "-".into()),
        r.ok
    )
}

/// One line for a UI event in the terminal, or `None` for events the
/// terminal does not show.
pub fn event_line(e: &UiEvent) -> Option<String> {
    Some(match e {
        // A success has no line: nothing is printed for it.
        UiEvent::Status(s) if s.is_final() && s.line().is_empty() => return None,
        UiEvent::Status(s) if s.is_final() => s.line(),
        // The terminal shows what was typed or corrected already.
        UiEvent::Status(_) | UiEvent::Partial(_) | UiEvent::Heard { .. } => return None,
        // The drawn cursor is the shell's; no frame is ever printed.
        UiEvent::Pointer(_)
        | UiEvent::PointerHide
        | UiEvent::Annotate { .. }
        | UiEvent::AnnotateClear
        | UiEvent::CircleMove(_)
        | UiEvent::ShapeMove { .. }
        | UiEvent::ShapeClear(_)
        | UiEvent::Listening(_)
        | UiEvent::CircleClear => return None,
        UiEvent::Shape(s) => match &s.label {
            Some(l) => format!("drawing round {l}"),
            None => "drawing".into(),
        },
        UiEvent::Circle { label, .. } => match label {
            Some(l) => format!("circle: {l}"),
            None => "circle".into(),
        },
        UiEvent::AnnotateMenu { path, .. } => format!("menu: {}", path.join(" \u{203a} ")),
        UiEvent::Corrected(pieces) => format!(
            "corrected: {}",
            pieces
                .iter()
                .map(|p| match &p.heard {
                    Some(h) => format!("[{} <- \"{h}\"]", p.text),
                    None => p.text.clone(),
                })
                .collect::<String>()
        ),
        UiEvent::Intended(s) => format!("intended: {s}"),
        UiEvent::Ask(q) => format!("question: {q}"),
        UiEvent::Reply { text, .. } => format!("reply: {text}"),
        UiEvent::Step(s) => format!("  {s}"),
        UiEvent::Notice(n) => format!("note: {n}"),
        UiEvent::Mode(m) => format!("mode: {m:?}"),
        UiEvent::Practice(p) => format!(
            "practice: {}/{} {}",
            p.index,
            p.total,
            p.phrase.as_deref().unwrap_or("(done)")
        ),
    })
}

struct Built {
    session: Session,
    world: Option<Arc<FixtureWorld>>,
    last: Arc<std::sync::Mutex<Option<Status>>>,
    /// The step planner's stats, for `--model-output-file`.
    plan_stats: Option<fallback::PlanStatsSource>,
    /// The gate rules behind confirmations not given (see [`rule_id`]).
    asked: Arc<std::sync::Mutex<Vec<String>>>,
    /// The pointer gestures tried and delivered.
    gestures: Arc<std::sync::Mutex<Gestures>>,
    /// The pixel route is on for this run.
    pixel_on: bool,
}

fn build_session(o: &Options, config: &Config, lines: &StdinLines) -> Result<Built, String> {
    let mode = one_shot_mode(o);
    let confirmer = Arc::new(TerminalConfirmer::new(
        lines.clone(),
        Duration::from_millis(config.confirm_countdown_ms),
    ));
    let asked: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let gestures: Arc<std::sync::Mutex<Gestures>> = Arc::default();
    let recorder: Arc<dyn Recorder> = Arc::new(PrintingRecorder(
        crate::record::for_logs(recorder_for(o.target), config.log_text),
        asked.clone(),
        gestures.clone(),
    ));
    let last = Arc::new(std::sync::Mutex::new(None));
    let sink = {
        let last = last.clone();
        Arc::new(move |e: UiEvent| {
            if let UiEvent::Status(s) = &e {
                if let Ok(mut l) = last.lock() {
                    *l = Some(s.clone());
                }
            }
            if let Some(line) = event_line(&e) {
                println!("{line}");
                let _ = std::io::stdout().flush();
            }
        })
    };
    let (mut parts, world): (Parts, _) = match o.target {
        Target::Fixture => {
            let world = Arc::new(FixtureWorld::new());
            (
                setup::fixture_parts(world.clone(), mode, confirmer, recorder)?,
                Some(world),
            )
        }
        Target::Mac => {
            #[cfg(target_os = "macos")]
            {
                let apps = setup::installed_apps();
                let parts = setup::mac_parts(
                    loader_for(Target::Mac)?,
                    mode,
                    confirmer,
                    recorder,
                    Some(Arc::new(setup::AppCandidates(apps))),
                    &o.pins,
                );
                (parts, None)
            }
            #[cfg(not(target_os = "macos"))]
            return Err("--target mac needs macOS".into());
        }
    };
    let mut fallback_config = config.fallback.clone();
    if let Some(t) = o.planner_thinking {
        fallback_config.planner_thinking = t;
    }
    let fb = fallback::build_with(
        &fallback_config,
        parts.loader.store(),
        o.model_output_file.is_some(),
    );
    if config.fallback.provider != crate::config::FallbackProvider::None {
        eprintln!("note: {}", fb.note);
    }
    parts.planner = fb.step_planner(&config.fallback);
    parts.plan_stats = fb.step_stats(&config.fallback);
    let plan_stats = parts.plan_stats.clone();
    parts.plan_apps = config.fallback.plan_apps.clone();
    parts.picker = fb.picker.clone();
    parts.parallel_spend = fb.parallel_spend.clone();
    parts.warm = fb.warm.clone();
    parts.pick_auto_run = config.pick_auto_run;
    parts.preferences = preference_parts(o.target);
    parts.ocr_locate = config.ocr_locate;
    parts.ocr = ocr_parts(o.target);
    parts.menus.enabled = config.menus.enabled;
    parts.learn.enabled = config.learn.enabled && !o.no_learn;
    parts.learn.source = fb.learn.clone();
    parts.no_learn = o.no_learn;
    // The pixel route as for `serve`: the planner is told pointer gestures
    // exist only when this executor may send them.
    parts.pixel = pixel_parts(o.target, config.pixel_route || o.pixel_route);
    let parts_pixel_on = parts.pixel.enabled;
    parts.speed = config.speed_mode;
    parts.background_mode = config.background_mode;
    parts.tier2 = crate::tier2::Tier2Parts {
        enabled: config.tier2.enabled && crate::tier2::AVAILABLE,
        load: crate::tier2::AVAILABLE.then(|| crate::tier2::loader(&config.tier2)),
    };
    let session = Session::new(parts, sink).map_err(|e| e.to_string())?;
    Ok(Built {
        session,
        world,
        last,
        plan_stats,
        asked,
        gestures,
        pixel_on: parts_pixel_on,
    })
}

fn mode_banner(mode: ExecMode) -> &'static str {
    match mode {
        ExecMode::DryRun => "dry run: nothing will be sent (use --real to deliver input)",
        _ => "REAL INPUT: actions will be delivered. Esc twice stops.",
    }
}

fn fixture_state(world: &FixtureWorld) -> String {
    let m = world.model();
    format!(
        "fixture: window \"{}\", status \"{}\", messages sent {}",
        m.window_title(),
        m.status(),
        world.sent_messages().len()
    )
}

/// Writes the planner's raw output of the request (`--model-output-file`)
/// to `path` as JSON: `{"turns": ["<turn 1>", ...], "truncated": false}`,
/// empty `turns` when no plan ran. The file is new (an existing file or a
/// symbolic link at `path` is refused: never overwritten, never followed)
/// and readable by this user only (mode 0600). The text is the model's and
/// may quote the screen: it goes to this file only.
pub fn write_model_output(
    path: &std::path::Path,
    out: Option<&reflex_plan::ModelOutput>,
) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let json = serde_json::json!({
        "turns": out.map(|o| o.turns.clone()).unwrap_or_default(),
        "truncated": out.is_some_and(|o| o.truncated),
    });
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        // O_CREAT | O_EXCL: fails on any existing entry, a link included,
        // without following it.
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => "the file already exists".to_owned(),
            _ => format!("cannot create the file: {e}"),
        })?;
    let text = serde_json::to_string(&json).map_err(|e| e.to_string())?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.write_all(b"\n"))
        .map_err(|e| format!("cannot write the file: {e}"))
}

fn one_request(b: &mut Built, text: &str) -> bool {
    b.session.handle(crate::Input::Typed(text.to_owned()));
    if let Some(w) = &b.world {
        if b.session.mode() != ExecMode::DryRun {
            println!("{}", fixture_state(w));
        }
    }
    matches!(
        b.last.lock().ok().and_then(|l| l.clone()),
        Some(Status::Done { .. })
    )
}

/// Runs the command line; returns the process exit code.
pub fn main(args: &[String]) -> i32 {
    let o = match parse(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("reflex: {e}\n\n{USAGE}");
            return 2;
        }
    };
    let cmd = o.command.first().map(String::as_str).unwrap_or("help");
    // One engine acts at a time: held until this returns (or the process
    // ends, however it ends).
    let _lock = match engine_lock(&o, cmd, paths::support_dir().as_deref()) {
        Ok(l) => l,
        Err((line, code)) => {
            eprintln!("reflex {cmd}: {line}");
            return code;
        }
    };
    match cmd {
        "help" | "-h" | "--help" => {
            print!("{USAGE}");
            0
        }
        "run" => {
            let text = o.command[1..].join(" ");
            if text.trim().is_empty() {
                eprintln!("reflex run: give the request, for example: reflex run \"open notes\"");
                return 2;
            }
            let config = load_config();
            let lines = StdinLines::start();
            let mut b = match build_session(&o, &config, &lines) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("reflex: {e}");
                    return 1;
                }
            };
            println!("{}", mode_banner(b.session.mode()));
            // The provider's connection opens while the request is read and
            // matched (nothing is sent but the connection itself).
            b.session.warm();
            let done = one_request(&mut b, &text);
            // Where the time went, and the plan's counts: numbers only.
            if let Some(t) = b.session.last_timing() {
                println!("{}", t.line());
            }
            // Nobody answered (an unattended run): which rules asked.
            if let Some(line) = b.asked.lock().ok().and_then(|a| asked_line(&a)) {
                println!("{line}");
            }
            // Whether a pointer gesture went out (numbers only).
            if let Some(line) = b
                .gestures
                .lock()
                .ok()
                .and_then(|g| gesture_line(*g, b.pixel_on))
            {
                println!("{line}");
            }
            if let Some(s) = b.plan_stats.as_ref().map(|f| f()).filter(|s| s.turns > 0) {
                println!("{}", crate::timing::plan_line(&s));
            }
            if let Some(path) = &o.model_output_file {
                let stats = b.plan_stats.as_ref().map(|f| f());
                let out = stats.as_ref().and_then(|s| s.model_output.as_ref());
                if let Err(e) = write_model_output(path, out) {
                    // The reason only: never the text.
                    eprintln!("reflex run: model output not written: {e}");
                    return 1;
                }
            }
            if done {
                0
            } else {
                1
            }
        }
        "repl" => {
            let config = load_config();
            let lines = StdinLines::start();
            let mut b = match build_session(&o, &config, &lines) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("reflex: {e}");
                    return 1;
                }
            };
            println!("{}", mode_banner(b.session.mode()));
            println!("type a request and press return; end of input (ctrl-d) quits");
            loop {
                print!("> ");
                let _ = std::io::stdout().flush();
                let Some(line) = lines.next(None) else { break };
                if matches!(line.trim(), "quit" | "exit") {
                    break;
                }
                one_request(&mut b, &line);
            }
            0
        }
        "routes" => routes(&o),
        "apps" => {
            let apps = setup::installed_apps();
            for a in &apps {
                println!("{:<40} {}", a.name, a.bundle_id);
            }
            println!("{} installed apps", apps.len());
            0
        }
        "doctor" => {
            let config = load_config();
            print!("{}", doctor::render(&doctor::checks(&config)));
            0
        }
        "serve" => serve_command(&o),
        "phrases" => phrases(&o),
        "menus" => menus(&o),
        "confirms" => {
            let Some(path) = crate::confirms::ConfirmMemory::default_location() else {
                eprintln!("reflex confirms: no support folder (HOME is not set)");
                return 1;
            };
            let memory = crate::confirms::ConfirmMemory::at(path);
            let mut out = std::io::stdout().lock();
            match confirms_command(&memory, &o.command[1..], &mut out) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("reflex confirms: {e}");
                    1
                }
            }
        }
        "recordings" => {
            let Some(dir) = paths::recordings_dir() else {
                eprintln!("reflex recordings: no support folder (HOME is not set)");
                return 1;
            };
            let mut out = std::io::stdout().lock();
            match recordings_command(&dir, &o.command[1..], &mut out) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("reflex recordings: {e}");
                    1
                }
            }
        }
        "log" => {
            let Some(path) = paths::log_file() else {
                eprintln!("reflex log: no request log (HOME is not set)");
                return 1;
            };
            let mut out = std::io::stdout().lock();
            match log_command(&path, &o.command[1..], o.text, &mut out) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("reflex log: {e}");
                    1
                }
            }
        }
        other => {
            eprintln!("reflex: unknown command {other:?}\n\n{USAGE}");
            2
        }
    }
}

/// The kept presses in `dir`: one WAV each.
pub(crate) fn recordings_in(dir: &std::path::Path) -> Result<usize, String> {
    match std::fs::read_dir(dir) {
        Ok(rd) => Ok(rd
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|x| x == "wav"))
            .count()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e.to_string()),
    }
}

/// `reflex recordings path|count|clear` on the folder `dir`. `clear`
/// prints how many presses it deletes, then deletes every file in the
/// folder (the WAVs and the index); the folder itself stays.
pub fn recordings_command(
    dir: &std::path::Path,
    args: &[String],
    out: &mut dyn Write,
) -> Result<(), String> {
    let io = |e: std::io::Error| e.to_string();
    match args.first().map(String::as_str) {
        Some("path") => writeln!(out, "{}", dir.display()).map_err(io),
        Some("count") => {
            let n = recordings_in(dir)?;
            writeln!(out, "{n} recordings").map_err(io)
        }
        Some("clear") => {
            let n = recordings_in(dir)?;
            writeln!(out, "deleting {n} recordings").map_err(io)?;
            let entries = match std::fs::read_dir(dir) {
                Ok(rd) => rd.filter_map(Result::ok).collect::<Vec<_>>(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(e) => return Err(e.to_string()),
            };
            for e in entries {
                if e.file_type().is_ok_and(|t| t.is_file()) {
                    std::fs::remove_file(e.path()).map_err(io)?;
                }
            }
            writeln!(out, "deleted").map_err(io)
        }
        _ => Err("use: reflex recordings path|count|clear".into()),
    }
}

/// The speech parts of a session, and what to tell the user about them.
#[derive(Default)]
struct Speech {
    transcriber: Option<Arc<dyn reflex_types::Transcriber>>,
    error: Option<crate::session::SpeechError>,
    sound_wait: Option<crate::session::SoundWait>,
    ready: Option<Box<dyn FnOnce() -> Result<u64, String> + Send>>,
    notes: Vec<String>,
    /// Gives the recognizer the command phrases.
    phrases: Option<crate::session::PhraseSink>,
    /// Gives the recognizer the phrases of the moment (a prompt's answers).
    context: Option<crate::serve::ContextSink>,
    /// Gives the recognizer the commands about the app in front.
    front: Option<crate::front::FrontSink>,
    /// A phrase list is set for the transcriber: a final with no `Heard`
    /// before it has an unknown raw text.
    phrases_active: bool,
    /// The status line for the menu. Speech is optional: a missing helper,
    /// missing models or no microphone permission is a status, never an
    /// error at start.
    status: Option<crate::protocol::SpeechInfo>,
    /// Starts or stops keeping presses (config `keep_audio`) while the
    /// engine runs.
    keep_audio: Option<Box<dyn Fn(bool) + Send>>,
    /// Mutes or unmutes (config `mic_muted`) while the engine runs.
    mic_muted: Option<Box<dyn Fn(bool) + Send>>,
    /// Turns hands-free on or off (config `hands_free`) while the engine
    /// runs.
    hands_free: Option<Box<dyn Fn(bool) + Send>>,
    /// The hands-free events, for `serve` (the recognizer listens without
    /// the key only once this is read).
    listen: Option<std::sync::mpsc::Receiver<crate::events::HandsFree>>,
    /// Whether the last press was taken while muted.
    muted: Option<crate::session::MutedProbe>,
    /// The speech helper's health, as `speech` lines for the shell (it
    /// died, restarts, is ready again, or is off for good).
    health: Option<std::sync::mpsc::Receiver<crate::protocol::SpeechInfo>>,
    /// Keeps practice presses with their label, whatever `keep_audio` says.
    keep_label: Option<crate::practice::KeepLabel>,
    /// Drops the kept copy of an aborted press.
    discard_press: Option<crate::practice::DiscardPress>,
    /// The press verdict, capture state and exemplars (see
    /// [`crate::press`]); the file and the switch are set by the caller.
    press: crate::press::PressParts,
}

#[cfg(target_os = "macos")]
fn speech(config: &Config) -> Speech {
    // The microphone (config `mic_device`; empty: the system default).
    let mic_device = (!config.mic_device.is_empty()).then(|| config.mic_device.clone());
    let sp = speech_from(reflex_voice::TranscriberConfig {
        keep_audio_dir: config.keep_audio.then(paths::recordings_dir).flatten(),
        mic_device,
        // Off by default; it listens only once `serve` reads the events.
        hands_free: config.hands_free,
        ..reflex_voice::TranscriberConfig::default()
    });
    if config.mic_muted {
        if let Some(mute) = &sp.mic_muted {
            mute(true);
        }
    }
    sp
}

/// The helper's health as `speech` lines for the shell.
#[cfg(target_os = "macos")]
fn health_lines(
    t: &Arc<reflex_voice::LocalTranscriber>,
) -> std::sync::mpsc::Receiver<crate::protocol::SpeechInfo> {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    t.set_health_listener(Some(Arc::new(move |h| {
        if let Ok(tx) = tx.lock() {
            let _ = tx.send(speech_line(&h));
        }
    })));
    rx
}

/// The `speech` line for a helper health event.
pub fn speech_line(h: &reflex_voice::HelperHealth) -> crate::protocol::SpeechInfo {
    use crate::protocol::{SpeechInfo, SpeechState};
    match h {
        reflex_voice::HelperHealth::Restarting { attempt, of } => SpeechInfo {
            state: SpeechState::Loading,
            line: format!(
                "Speech: restarting (the speech helper stopped; attempt {attempt} of {of})"
            ),
        },
        reflex_voice::HelperHealth::Ready => SpeechInfo {
            state: SpeechState::Ready,
            line: "Speech: ready again".into(),
        },
        reflex_voice::HelperHealth::Failed(_) => SpeechInfo {
            state: SpeechState::Unavailable,
            line: "Speech: off (the speech helper keeps stopping; restart Reflex); typing works"
                .into(),
        },
    }
}

/// The hands-free events of `t`, as `serve` reads them. A run that ends
/// with an error while no press is capturing turned hands-free off (it
/// could not record): that is reported as [`crate::events::HandsFree::Stopped`].
#[cfg(target_os = "macos")]
fn hands_free_events(
    t: &Arc<reflex_voice::LocalTranscriber>,
) -> std::sync::mpsc::Receiver<crate::events::HandsFree> {
    use crate::events::HandsFree;
    use reflex_voice::HandsFreeEvent;
    let rx = t.hands_free_events();
    let (tx, out) = std::sync::mpsc::channel();
    let t = t.clone();
    std::thread::spawn(move || {
        for ev in rx {
            let msg = match ev {
                HandsFreeEvent::Listening(on) => HandsFree::Listening(on),
                HandsFreeEvent::Transcript(ev) => HandsFree::Transcript(ev),
            };
            let ended = msg == HandsFree::Listening(false);
            if tx.send(msg).is_err() {
                return;
            }
            if ended && !t.is_capturing() {
                if let Some(e) = t.take_error() {
                    if tx.send(HandsFree::Stopped(e.to_string())).is_err() {
                        return;
                    }
                }
            }
        }
    });
    out
}

/// The file the recognizer needs to prefer known phrases, in the models
/// folder.
pub const PHRASE_MODEL: &str = "parakeet-tdt-0.6b-v2-coreml/RNNTJoint.mlmodelc";

/// The command that fetches [`PHRASE_MODEL`].
pub const PHRASE_MODEL_COMMAND: &str = "crates/reflex-voice/scripts/download-models.sh tdt";

/// Whether the models folder has [`PHRASE_MODEL`].
pub fn phrase_model_present(models: &std::path::Path) -> bool {
    models.join(PHRASE_MODEL).exists()
}

/// Whether the hello says presses are kept, and how.
pub fn keep_audio_note(keep_audio: bool) -> Option<String> {
    keep_audio.then(|| {
        "keeping audio: each talk-key press and its transcript are saved in the \
         recordings folder on this Mac; nothing is uploaded (keep_audio in config.yaml)"
            .to_owned()
    })
}

#[cfg(target_os = "macos")]
fn speech_from(config: reflex_voice::TranscriberConfig) -> Speech {
    use crate::protocol::{SpeechInfo, SpeechState};
    use reflex_voice::LocalTranscriber;
    let models = config
        .models_dir
        .clone()
        .or_else(|| reflex_voice::locate::models_dir().ok());
    let phrase_model = models.as_deref().is_some_and(phrase_model_present);
    match LocalTranscriber::new(config) {
        Ok(t) => {
            let t = Arc::new(t);
            let (errors, ready, sounds) = (t.clone(), t.clone(), t.clone());
            let mut notes = vec![SPEECH_GAP.into()];
            let phrases: Option<crate::session::PhraseSink> = if phrase_model {
                let p = t.clone();
                Some(Arc::new(move |list: Vec<String>| {
                    let n = list.len();
                    p.set_phrases(list);
                    // Reports when the recognizer uses them (the count only).
                    let until = std::time::Instant::now() + Duration::from_secs(60);
                    while std::time::Instant::now() < until {
                        if let Some((count, ms)) = p.phrases_ready() {
                            eprintln!("phrases ready: {count} of {n} (prepared in {ms:.0} ms)");
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }))
            } else {
                // Recognition works as before, without preferred phrases.
                eprintln!("phrases off: {PHRASE_MODEL} missing; run {PHRASE_MODEL_COMMAND}");
                notes.push(format!(
                    "phrase preference off: a model file is missing (run {PHRASE_MODEL_COMMAND})"
                ));
                None
            };
            // The standing setting only: practice never changes it.
            let k = t.clone();
            let keep_audio: Box<dyn Fn(bool) + Send> = Box::new(move |on: bool| {
                k.set_keep_audio_dir(on.then(paths::recordings_dir).flatten())
            });
            let l = t.clone();
            // Starting practice is the consent: each practice press, and
            // that press only, is kept with its label even when keep_audio
            // is off. Without a recordings folder nothing is kept.
            let keep_label: crate::practice::KeepLabel = Arc::new(move |label: Option<String>| {
                l.set_practice_keep(label.and_then(|label| {
                    paths::recordings_dir().map(|dir| reflex_voice::PracticeKeep { dir, label })
                }))
            });
            let d = t.clone();
            let discard_press: crate::practice::DiscardPress =
                Arc::new(move || d.discard_live_keep());
            let m = t.clone();
            let mic_muted: Box<dyn Fn(bool) + Send> = Box::new(move |on| m.set_muted(on));
            let h = t.clone();
            let hands_free: Box<dyn Fn(bool) + Send> = Box::new(move |on| h.set_hands_free(on));
            let r = t.clone();
            let muted: crate::session::MutedProbe = Arc::new(move || {
                r.last_no_speech_reason() == Some(reflex_voice::NoSpeechReason::Muted)
            });
            let listen = hands_free_events(&t);
            let health = health_lines(&t);
            let c = t.clone();
            let context: crate::serve::ContextSink =
                Arc::new(move |list: Vec<String>| c.set_context_phrases(list));
            let (v, cap, ex) = (t.clone(), t.clone(), t.clone());
            let press = crate::press::PressParts {
                verdict: Some(Arc::new(move |d| v.wait_press_verdict(d))),
                capturing: Some(Arc::new(move || cap.is_capturing())),
                exemplars: Some(Arc::new(move |e| ex.set_exemplars(e))),
                ..crate::press::PressParts::default()
            };
            let f = t.clone();
            let front: crate::front::FrontSink =
                Arc::new(move |list: Vec<String>| f.set_front_phrases(list));
            Speech {
                phrases,
                context: phrase_model.then_some(context),
                front: phrase_model.then_some(front),
                phrases_active: phrase_model,
                transcriber: Some(t),
                error: Some(Arc::new(move || errors.take_error())),
                sound_wait: Some(Arc::new(move |d| sounds.wait_utterance_sound(d))),
                ready: Some(Box::new(move || {
                    ready
                        .wait_ready(Duration::from_secs(120))
                        .map_err(|e| e.to_string())
                })),
                notes,
                keep_audio: Some(keep_audio),
                mic_muted: Some(mic_muted),
                hands_free: Some(hands_free),
                listen: Some(listen),
                muted: Some(muted),
                health: Some(health),
                keep_label: Some(keep_label),
                discard_press: Some(discard_press),
                press,
                status: Some(SpeechInfo {
                    state: SpeechState::Loading,
                    line: "Speech: loading models".into(),
                }),
            }
        }
        Err(e) => Speech {
            notes: vec![format!("speech unavailable: {e}; typed requests work")],
            status: Some(SpeechInfo {
                state: SpeechState::Unavailable,
                line: "Speech: off (see reflex doctor); typing works".into(),
            }),
            ..Speech::default()
        },
    }
}

/// The pixel route for `serve` and `run` (config `pixel_route`, off by
/// default): on this Mac a `MacPointer` that leaves out the windows of the
/// process that started the engine (its parent: for `serve` the shell,
/// whose drawn pointer never takes a click; for `run` the terminal). Off
/// for the fixture target.
fn pixel_parts(target: Target, enabled: bool) -> crate::session::PixelParts {
    if !enabled || target != Target::Mac {
        return crate::session::PixelParts::default();
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: getppid has no preconditions and cannot fail.
        let shell = unsafe { libc::getppid() };
        crate::session::PixelParts {
            enabled: true,
            pointer: Some(Arc::new(reflex_act::mac::MacPointer::new().ignoring(shell))),
        }
    }
    #[cfg(not(target_os = "macos"))]
    crate::session::PixelParts::default()
}

/// The user's preferences ("remember that …") for `target`: read from the
/// support folder on this Mac; in memory only for the fixture target.
fn preference_parts(target: Target) -> crate::prefs::PreferenceParts {
    match (target, paths::support_dir()) {
        (Target::Mac, Some(dir)) => {
            let (parts, err) = crate::prefs::PreferenceParts::in_dir(&dir);
            if let Some(e) = err {
                eprintln!("warning: {e}; no preferences are used");
            }
            parts
        }
        _ => crate::prefs::PreferenceParts::default(),
    }
}

/// The screen for `ocr_locate`: this Mac's (in a build with the `ocr`
/// feature) only for the real target; never for the fixture world.
fn ocr_parts(target: Target) -> crate::ocr_locate::OcrParts {
    match target {
        Target::Mac => crate::ocr_locate::OcrParts::system(),
        _ => crate::ocr_locate::OcrParts::default(),
    }
}

/// When speech starts, shown in the hello and by `doctor`.
pub const SPEECH_GAP: &str = "speech start: the microphone starts at key down; see the reflex-voice capture line for the time to the first sample";

fn serve_command(o: &Options) -> i32 {
    let config = load_config();
    let mode = mode_for(o, &config);
    let target = o.target;
    let show_cursor = config.show_cursor;
    let show_me = config.show_me;
    let early = crate::early::EarlyParts {
        enabled: config.act_early,
        stable_ms: config.act_early_stable_ms,
    };
    let pick_auto_run = config.pick_auto_run;
    let ocr_locate = config.ocr_locate;
    let plan_context = crate::session::PlanContextParts {
        instructions: crate::settings::instructions_of(&config),
        memory: config.plan_memory,
    };
    let pixel_route = config.pixel_route;
    let sound_match = config.sound_match_enabled;
    let pins = o.pins.clone();
    let mut notes = Vec::new();
    // The fixture target never opens the microphone.
    let fixture_speech = || Speech {
        notes: vec!["speech is off for --target fixture".into()],
        status: Some(crate::protocol::SpeechInfo {
            state: crate::protocol::SpeechState::Off,
            line: "Speech: off for --target fixture".into(),
        }),
        ..Speech::default()
    };
    // `--no-speech`: the helper is never started, so the microphone is
    // never opened.
    let no_speech = || Speech {
        notes: vec!["speech is off (--no-speech); typed requests work".into()],
        status: Some(crate::protocol::SpeechInfo {
            state: crate::protocol::SpeechState::Off,
            line: "Speech: off (--no-speech); typing works".into(),
        }),
        ..Speech::default()
    };
    #[cfg(target_os = "macos")]
    let sp = if o.no_speech {
        no_speech()
    } else if target == Target::Mac {
        speech(&config)
    } else {
        fixture_speech()
    };
    #[cfg(not(target_os = "macos"))]
    let sp = if o.no_speech {
        no_speech()
    } else {
        fixture_speech()
    };
    let Speech {
        transcriber,
        error: speech_error,
        sound_wait,
        ready: speech_ready,
        notes: speech_notes,
        phrases,
        context: context_phrases,
        front: front_sink,
        phrases_active,
        status: speech_status,
        keep_audio: keep_audio_switch,
        mic_muted: mute_switch,
        hands_free: hands_free_switch,
        listen,
        muted: muted_probe,
        health,
        keep_label,
        discard_press,
        press,
    } = sp;
    notes.extend(speech_notes);
    if target == Target::Mac {
        notes.extend(keep_audio_note(config.keep_audio));
    }
    // The loader is made before the fallback, so the step planner reads
    // the same store the session fills. Errors are reported by `build`.
    let fixture_loader = (target == Target::Fixture).then(|| FixtureLoader::new().map(Arc::new));
    #[cfg(target_os = "macos")]
    let mac_loader = (target == Target::Mac).then(|| {
        let apps = setup::installed_apps();
        DiskLoader::new(
            db_path(),
            paths::support_dir().map(|d| reflex_store::UserFiles::in_dir(&d)),
            apps.clone(),
        )
        .map(|l| (l, apps))
    });
    #[cfg(target_os = "macos")]
    let store = match (&fixture_loader, &mac_loader) {
        (Some(Ok(l)), _) => l.store(),
        (_, Some(Ok((l, _)))) => l.store(),
        _ => None,
    };
    #[cfg(not(target_os = "macos"))]
    let store = match &fixture_loader {
        Some(Ok(l)) => l.store(),
        _ => None,
    };
    let fb = fallback::build_with_store(&config.fallback, store.clone());
    let has_fallback = config.fallback.provider != crate::config::FallbackProvider::None;
    if has_fallback {
        notes.push(fb.note.clone());
    }
    let log_text_flag = Arc::new(std::sync::atomic::AtomicBool::new(config.log_text));
    let info = crate::serve::ServeInfo {
        phrases_active,
        context_phrases,
        talk_key: crate::protocol::TalkKeyInfo {
            name: config.talk_key.name().into(),
            keycode: config.talk_key.keycode(),
        },
        command_key: Some((&config.command_key).into()),
        overlay: crate::protocol::OverlayInfo {
            position: config.overlay.position.name().into(),
            linger_ms: config.overlay.linger_ms,
        },
        confirm_countdown: Duration::from_millis(config.confirm_countdown_ms),
        notes,
        routes_dir: paths::routes_dir().map(|p| p.display().to_string()),
        log_file: paths::log_file().map(|p| p.display().to_string()),
        spend: has_fallback
            .then(|| Box::new(fallback::spend_line) as Box<dyn Fn() -> String + Send>),
        speech_ready,
        speech: speech_status,
        permissions: Some(Arc::new(crate::doctor::ProcessPermissions)),
        // Reads never prompt; the prompt only on the user's click.
        #[cfg(target_os = "macos")]
        automation: Some(Arc::new(crate::automation::MacProbe)),
        #[cfg(not(target_os = "macos"))]
        automation: None,
        hands_free: listen,
        speech_health: health,
        // Only the engine that holds the engine lock opens the socket.
        socket: needs_lock(o, "serve")
            .then(paths::support_dir)
            .flatten()
            .map(|d| crate::socket::SocketConfig {
                path: d.join(crate::socket::SOCKET_NAME),
                allow_real: o.allow_socket_real,
            }),
        settings: Some(crate::settings::SettingsHost {
            config_path: paths::config_file(),
            config: config.clone(),
            values: (&config).into(),
            fallback_config: config.fallback.clone(),
            log_text: Some(log_text_flag.clone()),
            keep_audio: keep_audio_switch,
            mic_muted: mute_switch,
            hands_free: hands_free_switch,
            // The same build as at start: the stored key and the spend
            // guard apply.
            build_fallback: Some(Box::new(move |cfg: &crate::config::Fallback| {
                let fb = fallback::build_with_store(cfg, store.clone());
                (crate::settings::FallbackSwap::of(&fb, cfg), fb.note.clone())
            })),
            recordings: Box::new(|| {
                paths::recordings_dir()
                    .and_then(|d| recordings_in(&d).ok())
                    .map(|n| n as u64)
            }),
            spend: Box::new(fallback::spend_figures),
        }),
    };
    let planner = fb.step_planner(&config.fallback);
    let plan_stats = fb.step_stats(&config.fallback);
    let plan_apps = config.fallback.plan_apps.clone();
    let picker = fb.picker.clone();
    let parallel_spend = fb.parallel_spend.clone();
    let warm = fb.warm.clone();
    let learn = crate::learn::LearnParts {
        enabled: config.learn.enabled,
        source: fb.learn.clone(),
        ..Default::default()
    };
    let (vocab_planner, forms) = (fb.vocab_planner, fb.forms);
    let project_dirs = config.project_paths();
    let menus_enabled = config.menus.enabled;
    let countdown_ms = config.confirm_countdown_ms;
    let (speed_mode, background_mode) = (config.speed_mode, config.background_mode);
    let tier2 = crate::tier2::Tier2Parts {
        enabled: config.tier2.enabled && crate::tier2::AVAILABLE,
        load: crate::tier2::AVAILABLE.then(|| crate::tier2::loader(&config.tier2)),
    };
    // Phrases misheard before, for practice: read from this Mac's request
    // log only while it holds request text. Nothing is sent anywhere.
    let practice_misheard: crate::practice::MisheardSource = {
        let text_on = log_text_flag.clone();
        Arc::new(move || {
            if target != Target::Mac || !text_on.load(std::sync::atomic::Ordering::SeqCst) {
                return Vec::new();
            }
            paths::log_file()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|t| crate::practice::misheard_in_log(&t, 20))
                .unwrap_or_default()
        })
    };
    let stdin = std::io::stdin().lock();
    let result = crate::serve::serve(stdin, std::io::stdout(), info, move |confirmer| {
        let recorder: Arc<dyn Recorder> = Arc::new(crate::record::LogTextSwitch::new(
            recorder_for(target),
            log_text_flag,
        ));
        let mut parts = match target {
            Target::Fixture => {
                let mut p =
                    setup::fixture_parts(Arc::new(FixtureWorld::new()), mode, confirmer, recorder)?;
                if let Some(l) = fixture_loader {
                    p.loader = l?;
                }
                p
            }
            Target::Mac => {
                #[cfg(target_os = "macos")]
                {
                    let (loader, apps) =
                        mac_loader.ok_or_else(|| "no loader for --target mac".to_owned())??;
                    // Vocabulary correction (D35): stored terms, on-screen
                    // terms in memory, project terms; extra spoken forms
                    // only with the Claude fallback.
                    let vocab = crate::vocab::VocabParts {
                        terms: Some(loader.terms()),
                        screen: Some(Arc::new(crate::vocab::MatchScreen)),
                        project_dirs,
                        forms,
                        planner: vocab_planner,
                        confirm_countdown_ms: countdown_ms,
                        ..crate::vocab::VocabParts::default()
                    };
                    let mut p = setup::mac_parts(
                        Arc::new(loader),
                        mode,
                        confirmer,
                        recorder,
                        Some(Arc::new(setup::AppCandidates(apps))),
                        &pins,
                    );
                    p.vocab = Some(vocab);
                    p
                }
                #[cfg(not(target_os = "macos"))]
                return Err("--target mac needs macOS".into());
            }
        };
        parts.transcriber = transcriber;
        parts.phrases = phrases;
        parts.front_phrases = front_sink
            .clone()
            .map(|sink| Arc::new(crate::front::FrontPhrases::new(sink)));
        parts.phrases_active = phrases_active;
        parts.speech_error = speech_error;
        parts.mic_muted = muted_probe;
        parts.sound_wait = sound_wait;
        parts.keep_label = keep_label;
        parts.discard_press = discard_press;
        // The drawn cursor: only `serve` has a shell to draw it.
        parts.pointer.enabled = show_cursor;
        parts.show_me = show_me;
        parts.early = early;
        parts.plan_context = plan_context;
        parts.pixel = pixel_parts(target, pixel_route);
        parts.press = crate::press::PressParts {
            exemplar_file: paths::support_dir().map(|d| d.join(crate::press::EXEMPLAR_FILE)),
            sound_match,
            ..press.clone()
        };
        parts.practice_misheard = Some(practice_misheard);
        parts.planner = planner;
        parts.plan_stats = plan_stats;
        parts.plan_apps = plan_apps;
        parts.picker = picker;
        parts.parallel_spend = parallel_spend;
        parts.warm = warm;
        parts.pick_auto_run = pick_auto_run;
        parts.preferences = preference_parts(target);
        parts.ocr_locate = ocr_locate;
        parts.ocr = ocr_parts(target);
        parts.menus.enabled = menus_enabled;
        parts.learn = learn;
        parts.speed = speed_mode;
        parts.background_mode = background_mode;
        parts.tier2 = tier2;
        parts.spend = Some(Arc::new(fallback::spend_figures));
        Ok(parts)
    });
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("reflex serve: {e}");
            1
        }
    }
}

fn menus(o: &Options) -> i32 {
    let loader = match loader_for(o.target).and_then(|l| l.load().map(|_| l)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("reflex menus: {e}");
            return 1;
        }
    };
    let source: Arc<dyn reflex_types::AxSource> = match o.target {
        Target::Fixture => Arc::new(FixtureWorld::new()),
        Target::Mac => {
            #[cfg(target_os = "macos")]
            {
                Arc::new(reflex_ax::MacAx::new())
            }
            #[cfg(not(target_os = "macos"))]
            {
                eprintln!("reflex menus: --target mac needs macOS");
                return 1;
            }
        }
    };
    let scanner = crate::menus::MenuScanner::new(loader.clone(), source.clone(), None);
    let installed = loader.installed_apps();
    let mut out = std::io::stdout().lock();
    match menus_command(
        &scanner,
        &installed,
        source.as_ref(),
        &o.command[1..],
        &mut out,
    ) {
        Ok(()) => {
            let forget = o.command.get(1).map(String::as_str) == Some("forget");
            if !forget && !load_config().menus.enabled {
                println!(
                    "menus are off (menus.enabled: false in config.yaml): the routines are stored and not used"
                );
            }
            0
        }
        Err(e) => {
            eprintln!("reflex menus: {e}");
            1
        }
    }
}

/// The app a command names: an installed app by display name or bundle
/// id (case ignored), else the text itself when it reads as a bundle id.
pub fn app_named(name: &str, installed: &[reflex_store::InstalledApp]) -> Option<(String, AppId)> {
    let n = name.trim();
    if n.is_empty() {
        return None;
    }
    installed
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(n) || a.bundle_id.eq_ignore_ascii_case(n))
        .map(|a| (a.name.clone(), AppId::from(a.bundle_id.clone())))
        .or_else(|| {
            (n.contains('.') && !n.contains(char::is_whitespace))
                .then(|| (n.to_owned(), AppId::from(n.to_owned())))
        })
}

/// `reflex menus <app>` (read the app's menus now and store its routines)
/// and `reflex menus forget <app>`.
pub fn menus_command(
    scanner: &crate::menus::MenuScanner,
    installed: &[reflex_store::InstalledApp],
    source: &dyn reflex_types::AxSource,
    args: &[String],
    w: &mut dyn Write,
) -> Result<(), String> {
    let io = |e: std::io::Error| e.to_string();
    let (forget, name) = match args.first().map(String::as_str) {
        Some("forget") => (true, args[1..].join(" ")),
        _ => (false, args.join(" ")),
    };
    if name.trim().is_empty() {
        return Err("give the app's name or bundle id, as `reflex apps` shows it".into());
    }
    let Some((display, app)) = app_named(&name, installed) else {
        return Err(format!("no installed app is called {:?}", name.trim()));
    };
    if forget {
        return if scanner.forget(&app)? {
            writeln!(w, "Forgot the menu routines of {display}").map_err(io)
        } else {
            Err(format!("no menu routines of {display}"))
        };
    }
    if crate::menus::is_reflex(&app) {
        return Err("Reflex's own menus are never read".into());
    }
    if matches!(source.running(&app), Ok(false)) {
        return Err(format!("{display} is not running: open it first"));
    }
    let scan = scanner.scan(&app)?;
    writeln!(
        w,
        "{display}: {} menu items read, {} routines stored ({} with a shortcut) in {} ms",
        scan.items, scan.stored, scan.with_shortcut, scan.elapsed_ms
    )
    .map_err(io)?;
    if scan.skipped.is_empty() {
        writeln!(w, "skipped: none").map_err(io)?;
    } else {
        writeln!(w, "skipped {}:", scan.skipped.len()).map_err(io)?;
        for (path, why) in &scan.skipped {
            writeln!(
                w,
                "  {}: {}",
                path.join(" > "),
                crate::menus::skip_reason(why)
            )
            .map_err(io)?;
        }
    }
    Ok(())
}

/// `reflex confirms list | forget <routine id> | clear` (D40).
pub fn confirms_command(
    memory: &crate::confirms::ConfirmMemory,
    args: &[String],
    w: &mut dyn Write,
) -> Result<(), String> {
    let io = |e: std::io::Error| e.to_string();
    match args.first().map(String::as_str) {
        Some("list") | None => {
            let all = memory.list();
            for r in &all {
                writeln!(
                    w,
                    "{}  route {} step {}  {}  ({})",
                    r.routine,
                    r.route,
                    r.step,
                    r.action,
                    r.reasons.join(", ")
                )
                .map_err(io)?;
            }
            writeln!(w, "{} remembered confirmations", all.len()).map_err(io)
        }
        Some("forget") => {
            let id = args[1..].join(" ");
            if id.trim().is_empty() {
                return Err("give the routine id, as `reflex confirms list` shows it".into());
            }
            match memory.forget(&id)? {
                0 => Err(format!("nothing remembered for {}", id.trim())),
                n => writeln!(w, "Forgot {n} for {}: it asks again", id.trim()).map_err(io),
            }
        }
        Some("clear") => {
            let n = memory.clear()?;
            writeln!(w, "Forgot {n}: every confirmation asks again").map_err(io)
        }
        Some(other) => Err(format!(
            "unknown confirms command {other:?}: list, forget or clear"
        )),
    }
}

/// `reflex log failures [-n N]` and `reflex log report` on the request log
/// at `path`, through `reflex_log::outcomes`. Request texts are shown only
/// when `text` is true. Reads only.
pub fn log_command(
    path: &std::path::Path,
    args: &[String],
    text: bool,
    w: &mut dyn Write,
) -> Result<(), String> {
    use reflex_log::outcomes::{recent_failures, render_failures, OutcomeReport, RECENT_FAILURES};
    let log = reflex_log::Store::new(path)
        .load()
        .map_err(|e| format!("reading {}: {e}", path.display()))?;
    let io = |e: std::io::Error| e.to_string();
    match args.first().map(String::as_str) {
        Some("failures") => {
            let n = match args.get(1).map(String::as_str) {
                None => RECENT_FAILURES,
                Some("-n") => args
                    .get(2)
                    .and_then(|v| v.parse().ok())
                    .ok_or("-n takes a number")?,
                Some(other) => return Err(format!("unexpected {other:?}: log failures [-n N]")),
            };
            write!(w, "{}", render_failures(&recent_failures(&log, n), text)).map_err(io)
        }
        Some("report") => {
            let mut report = OutcomeReport::build(&log);
            if !text {
                report.unmatched_texts.clear();
            }
            let mut s = String::new();
            report.render(&mut s);
            write!(w, "{s}").map_err(io)
        }
        other => Err(format!("unknown log command {other:?}: failures or report")),
    }
}

fn phrases(o: &Options) -> i32 {
    let loader = match loader_for(o.target) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("reflex: {e}");
            return 1;
        }
    };
    // Loaded as at start, so generated routines and installed app names
    // are known to the export filter.
    if let Err(e) = loader.load() {
        eprintln!("reflex: {e}");
        return 1;
    }
    let mut out = std::io::stdout().lock();
    match phrases_command(
        loader.as_ref(),
        &o.command[1..],
        o.out.as_deref(),
        private_terms(),
        &mut out,
    ) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("reflex phrases: {e}");
            1
        }
    }
}

/// `reflex phrases list | forget <phrase> | export`, on a loaded store.
/// `export` writes the phrase file to `out_file` only, and only when it is
/// given; `private_terms` are held back on top of what the store knows.
/// Nothing is sent anywhere.
pub fn phrases_command(
    loader: &dyn StoreLoader,
    args: &[String],
    out_file: Option<&std::path::Path>,
    private_terms: Vec<String>,
    w: &mut dyn Write,
) -> Result<(), String> {
    let io = |e: std::io::Error| e.to_string();
    match args.first().map(String::as_str) {
        Some("list") | None => {
            let all = loader.learned_phrases()?;
            for p in &all {
                writeln!(
                    w,
                    "\"{}\" -> {}  (successes {}, failures {}, {})",
                    p.phrase,
                    p.routine,
                    p.successes,
                    p.failures,
                    origin_name(p.origin)
                )
                .map_err(io)?;
            }
            writeln!(w, "{} learned phrases", all.len()).map_err(io)?;
            Ok(())
        }
        Some("forget") => {
            let phrase = args[1..].join(" ");
            if phrase.trim().is_empty() {
                return Err(
                    "give the phrase, for example: reflex phrases forget \"pull up my week\""
                        .into(),
                );
            }
            if loader.forget_phrase(&phrase)? {
                writeln!(w, "Forgot \"{}\"", phrase.trim()).map_err(io)?;
                Ok(())
            } else {
                Err(format!("no learned phrase \"{}\"", phrase.trim()))
            }
        }
        Some("export") => {
            let ctx = reflex_store::ExportContext {
                private_terms,
                ..reflex_store::ExportContext::default()
            };
            let export = loader.export_phrases(&ctx)?;
            writeln!(w, "Kept ({}), for the phrase file:", export.kept.len()).map_err(io)?;
            for k in &export.kept {
                writeln!(w, "  \"{}\" -> {}", k.phrase, k.routine).map_err(io)?;
            }
            writeln!(
                w,
                "Held back ({}), never written to the file:",
                export.held_back.len()
            )
            .map_err(io)?;
            for h in &export.held_back {
                writeln!(
                    w,
                    "  \"{}\" -> {}: {}",
                    h.phrase,
                    h.routine,
                    h.reason.as_str()
                )
                .map_err(io)?;
            }
            match out_file {
                Some(path) => {
                    std::fs::write(path, reflex_store::write_phrase_file(&export.kept))
                        .map_err(|e| format!("writing {}: {e}", path.display()))?;
                    writeln!(
                        w,
                        "Wrote {} phrases to {}. Read the file before committing it.",
                        export.kept.len(),
                        path.display()
                    )
                    .map_err(io)?;
                }
                None => writeln!(
                    w,
                    "Nothing written (give --out <path> to write the file). Read the file before \
                     committing it."
                )
                .map_err(io)?,
            }
            Ok(())
        }
        Some(other) => Err(format!(
            "unknown phrases command {other:?}: list, forget or export"
        )),
    }
}

fn origin_name(o: reflex_types::PhraseOrigin) -> &'static str {
    match o {
        reflex_types::PhraseOrigin::ModelChoice => "model choice",
        reflex_types::PhraseOrigin::AppLookup => "app lookup",
        reflex_types::PhraseOrigin::User => "taught by hand",
        reflex_types::PhraseOrigin::Bundled => "bundled",
    }
}

/// Words that name this user or this machine, for the export filter: the
/// login name, the full name, the computer and host names, and the parts
/// of the home folder path. Read locally, never printed or sent.
pub fn private_terms() -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    for var in ["USER", "LOGNAME"] {
        if let Ok(v) = std::env::var(var) {
            terms.push(v);
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        for c in std::path::Path::new(&home).components() {
            if let std::path::Component::Normal(s) = c {
                terms.push(s.to_string_lossy().into_owned());
            }
        }
    }
    let run = |cmd: &str, args: &[&str]| {
        std::process::Command::new(cmd)
            .args(args)
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    #[cfg(target_os = "macos")]
    {
        terms.extend(run("/usr/bin/id", &["-F"]));
        terms.extend(run("/usr/sbin/scutil", &["--get", "ComputerName"]));
        terms.extend(run("/usr/sbin/scutil", &["--get", "LocalHostName"]));
    }
    terms.extend(run("/bin/hostname", &[]));
    let mut out: Vec<String> = Vec::new();
    for t in terms {
        // Also as words: "Someones-MacBook.local" holds "someones".
        let words: Vec<&str> = t
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() > 2)
            .collect();
        for w in std::iter::once(t.trim()).chain(words.iter().copied()) {
            let w = w.trim().to_lowercase();
            if !w.is_empty() && !out.contains(&w) {
                out.push(w);
            }
        }
    }
    out
}

fn routes(o: &Options) -> i32 {
    let loaded = match loader_for(o.target).and_then(|l| l.load()) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("reflex: {e}");
            return 1;
        }
    };
    let s = &loaded.summary;
    for src in &s.sources {
        println!("{src}");
    }
    println!(
        "{} app maps, {} routines ({} active), {} entities",
        s.maps, s.routines, s.active, s.entities
    );
    if s.skipped.is_empty() {
        println!("skipped: none");
    } else {
        println!("skipped:");
        for (file, why) in &s.skipped {
            println!("  {file}: {why}");
        }
    }
    if !s.warnings.is_empty() {
        println!("warnings:");
        for w in &s.warnings {
            println!("  {w}");
        }
    }
    let routines = loaded.store.all_routines(None).unwrap_or_default();
    let menu_counts = menu_counts(&routines);
    if menu_counts.is_empty() {
        println!("menu routines: none (`reflex menus <app>` reads an app's menus)");
    } else {
        println!("menu routines:");
        for (app, n) in &menu_counts {
            println!("  {app}: {n}");
        }
    }
    let mut hidden = 0;
    let mut hidden_menus = 0;
    println!("routines:");
    for r in &routines {
        if !o.all && r.id.as_str().starts_with("open.") {
            hidden += 1;
            continue;
        }
        if !o.all && crate::menus::is_menu_routine(r) {
            hidden_menus += 1;
            continue;
        }
        let first = r
            .routes
            .first()
            .and_then(|route| route.steps().first().map(|s| describe_action(&s.action)))
            .unwrap_or_default();
        println!(
            "  {:<36} {:<8} \"{}\" -> {}",
            r.id.as_str(),
            format!("{:?}", r.status).to_lowercase(),
            r.triggers.first().map(String::as_str).unwrap_or(""),
            first
        );
    }
    if hidden > 0 {
        println!("  ... and {hidden} generated \"open\" routines (--all lists them)");
    }
    if hidden_menus > 0 {
        println!("  ... and {hidden_menus} menu routines (--all lists them)");
    }
    0
}

/// Menu routines per app (bundle id), sorted by app.
pub fn menu_counts(routines: &[reflex_types::Routine]) -> Vec<(String, usize)> {
    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    for r in routines.iter().filter(|r| crate::menus::is_menu_routine(r)) {
        let app = r
            .valid_for
            .as_ref()
            .map_or_else(|| "?".to_owned(), |v| v.app.as_str().to_owned());
        *counts.entry(app).or_default() += 1;
    }
    counts.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_missing_speech_helper_is_a_status_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let sp = speech_from(reflex_voice::TranscriberConfig {
            helper: Some(dir.path().join("no-helper-here")),
            models_dir: Some(dir.path().join("no-models")),
            ..reflex_voice::TranscriberConfig::default()
        });
        assert!(sp.transcriber.is_none() && sp.ready.is_none());
        let status = sp.status.unwrap();
        assert_eq!(status.state, crate::protocol::SpeechState::Unavailable);
        assert!(sp.notes.iter().any(|n| n.contains("typed requests work")));
    }

    #[test]
    fn recordings_path_count_and_clear() {
        let dir = tempfile::tempdir().unwrap();
        let rec = dir.path().join("recordings");
        let run = |a: &[&str]| {
            let mut out = Vec::new();
            recordings_command(&rec, &args(a), &mut out).map(|_| String::from_utf8(out).unwrap())
        };
        assert_eq!(run(&["count"]).unwrap(), "0 recordings\n");
        assert_eq!(run(&["path"]).unwrap(), format!("{}\n", rec.display()));
        std::fs::create_dir(&rec).unwrap();
        for f in ["a-0001.wav", "a-0002.wav", "index.jsonl"] {
            std::fs::write(rec.join(f), b"x").unwrap();
        }
        assert_eq!(run(&["count"]).unwrap(), "2 recordings\n");
        assert_eq!(run(&["clear"]).unwrap(), "deleting 2 recordings\ndeleted\n");
        assert_eq!(std::fs::read_dir(&rec).unwrap().count(), 0);
        assert!(run(&["bogus"]).is_err());
    }

    #[test]
    fn keeping_audio_is_off_by_default_and_said_when_on() {
        assert!(!Config::default().keep_audio);
        assert!(Config::parse("keep_audio: true").unwrap().keep_audio);
        assert_eq!(keep_audio_note(false), None);
        assert!(keep_audio_note(true)
            .unwrap()
            .contains("nothing is uploaded"));
    }

    #[test]
    fn parses_options_and_command() {
        let o = parse(&args(&[
            "--target", "fixture", "run", "open", "notes", "--real",
        ]))
        .unwrap();
        assert_eq!(o.target, Target::Fixture);
        assert!(o.real);
        assert_eq!(o.command, args(&["run", "open", "notes"]));
        let o = parse(&args(&["--pin", "fixture=42", "doctor"])).unwrap();
        assert_eq!(o.pins, vec![Pin::Process("fixture".into(), 42)]);
        assert!(parse(&args(&["--real", "--dry", "run", "x"])).is_err());
        assert!(parse(&args(&["--bogus"])).is_err());
        let o = parse(&args(&["run", "open", "notes", "--no-learn"])).unwrap();
        assert!(o.no_learn);
        assert!(!parse(&args(&["run", "x"])).unwrap().no_learn);
        let o = parse(&args(&[
            "run",
            "--model-output-file",
            "/tmp/x.json",
            "open notes",
        ]))
        .unwrap();
        assert_eq!(
            o.model_output_file.as_deref(),
            Some(std::path::Path::new("/tmp/x.json"))
        );
        assert_eq!(o.command, args(&["run", "open notes"]));
        // One-shot runs only, never serve; a path is needed.
        assert!(parse(&args(&["serve", "--model-output-file", "x.json"])).is_err());
        assert!(parse(&args(&["repl", "--model-output-file", "x.json"])).is_err());
        assert!(parse(&args(&["run", "x", "--model-output-file"])).is_err());
        // The planner's thinking, for one run.
        let o = parse(&args(&["run", "--planner-thinking", "default", "x"])).unwrap();
        assert_eq!(
            o.planner_thinking,
            Some(crate::config::PlannerThinking::Default)
        );
        assert_eq!(o.command, args(&["run", "x"]));
        assert!(parse(&args(&["run", "--planner-thinking", "high", "x"])).is_err());
        assert!(parse(&args(&["serve", "--planner-thinking", "off"])).is_err());
        // The pixel route for one run; never for serve.
        let o = parse(&args(&["run", "--pixel-route", "x"])).unwrap();
        assert!(o.pixel_route);
        assert_eq!(o.command, args(&["run", "x"]));
        assert!(!parse(&args(&["run", "x"])).unwrap().pixel_route);
        assert!(parse(&args(&["serve", "--pixel-route"])).is_err());
        assert!(parse(&args(&["repl", "--pixel-route"])).is_err());
    }

    #[test]
    fn the_app_is_real_by_default_and_a_one_shot_is_dry() {
        let o = parse(&args(&["serve"])).unwrap();
        assert_eq!(mode_for(&o, &Config::default()), ExecMode::Drive);
        let o = parse(&args(&["--dry", "serve"])).unwrap();
        assert_eq!(mode_for(&o, &Config::default()), ExecMode::DryRun);
        let dry = Config {
            start_mode: StartMode::Dry,
            ..Config::default()
        };
        let o = parse(&args(&["serve"])).unwrap();
        assert_eq!(mode_for(&o, &dry), ExecMode::DryRun);

        let o = parse(&args(&["run", "x"])).unwrap();
        assert_eq!(one_shot_mode(&o), ExecMode::DryRun);
        let o = parse(&args(&["--real", "run", "x"])).unwrap();
        assert_eq!(one_shot_mode(&o), ExecMode::Drive);
    }

    #[test]
    fn a_refused_confirmation_is_named_by_its_rule_ids_only() {
        assert_eq!(rule_id("submit:unknown-effect"), "submit");
        assert_eq!(rule_id("word:Delete everything"), "word");
        assert_eq!(rule_id("unknown-target"), "unknown-target");
        let gate = reflex_types::GateDecision {
            verdict: reflex_types::Verdict::Confirm,
            reasons: vec!["submit:unknown-effect".into(), "word:Remove all".into()],
            countdown_ms: 0,
        };
        let no = reflex_types::ConfirmationRecord {
            approved: false,
            answered_after_ms: None,
        };
        let rules = refused_rules(Some(&gate), Some(&no));
        assert_eq!(
            asked_line(&rules).as_deref(),
            Some("not confirmed, asked by rule: submit word")
        );
        let yes = reflex_types::ConfirmationRecord {
            approved: true,
            answered_after_ms: Some(1),
        };
        assert!(refused_rules(Some(&gate), Some(&yes)).is_empty());
        assert_eq!(asked_line(&[]), None);
    }

    #[test]
    fn the_gesture_line_says_whether_a_pointer_gesture_went_out() {
        use reflex_types::{Selector, StepAction};
        let record = |action: StepAction, ok: bool| -> ActionRecord {
            serde_json::from_value(serde_json::json!({
                "request_id": "r1", "ts_unix_ms": 1, "request": "x", "tier": "plan",
                "routine": null, "step_index": 0, "action": action, "rung": "pixel",
                "mode": "drive", "clocks": {}, "check": null, "gate": null,
                "confirmation": null, "retries": 0,
                "usage": {"calls": 0, "tokens_in": 0, "tokens_out": 0, "cost_usd": null},
                "local_model_calls": 0, "skipped": false, "ok": ok, "error": null
            }))
            .unwrap()
        };
        let drag = StepAction::Drag {
            from: Selector::id("a"),
            to: Selector::id("b"),
            from_at: None,
            to_at: None,
            hold_ms: 0,
        };
        let mut g = Gestures::default();
        g.count(&record(StepAction::Press("return".into()), true));
        assert_eq!(gesture_line(g, false), None);
        assert_eq!(
            gesture_line(g, true).as_deref(),
            Some("pointer gesture delivered: no (tried 0, delivered 0, pixel route on)")
        );
        g.count(&record(drag.clone(), false));
        assert_eq!(
            gesture_line(g, false).as_deref(),
            Some("pointer gesture delivered: no (tried 1, delivered 0, pixel route off)")
        );
        g.count(&record(drag, true));
        assert_eq!(
            gesture_line(g, true).as_deref(),
            Some("pointer gesture delivered: yes (tried 2, delivered 1, pixel route on)")
        );
    }

    #[test]
    fn the_model_output_file_is_new_private_and_never_a_link() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let out = reflex_plan::ModelOutput {
            turns: vec!["{\"goal\": \"x\"}".into(), "{\"done\": true}".into()],
            truncated: true,
        };
        let path = dir.path().join("out.json");
        write_model_output(&path, Some(&out)).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"turns": ["{\"goal\": \"x\"}", "{\"done\": true}"], "truncated": true})
        );
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // Never over an existing file.
        assert!(write_model_output(&path, None).is_err());
        assert!(std::fs::read_to_string(&path).unwrap().contains("goal"));
        // Never through a link, even one to a file that does not exist.
        let target = dir.path().join("elsewhere.json");
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(write_model_output(&link, None).is_err());
        assert!(!target.exists());
        // No plan ran: an empty list.
        let empty = dir.path().join("empty.json");
        write_model_output(&empty, None).unwrap();
        assert_eq!(
            std::fs::read_to_string(&empty).unwrap().trim(),
            r#"{"truncated":false,"turns":[]}"#
        );
    }
}
