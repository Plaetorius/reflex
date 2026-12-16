//! The command-line face of the `reflex` binary.

use crate::config::{Config, StartMode};
use crate::confirm::{StdinLines, TerminalConfirmer};
use crate::events::{Status, UiEvent};
use crate::session::{describe_action, Parts, Session, StoreLoader};
use crate::setup::{self, DiskLoader, FixtureLoader, Pin};
use crate::{doctor, fallback, paths};
use fixture_app::FixtureWorld;
use reflex_types::{ActionRecord, ExecMode, Recorder, RequestRecord};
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
  doctor            permissions, fallback key (never shown), spend, speech, files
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
  --all                  with `routes`: also list generated \"open\" routines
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
    Ok(o)
}

/// The mode for these options and this configuration: `--dry` wins, then
/// `--real`, then the configuration (dry by default).
pub fn mode_for(o: &Options, config: &Config) -> ExecMode {
    if o.dry {
        ExecMode::DryRun
    } else if o.real || config.start_mode == StartMode::Real {
        ExecMode::Drive
    } else {
        ExecMode::DryRun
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
            eprintln!("warning: {e}; using the defaults");
            Config::default()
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

/// The request log. A fixture run is not logged: it is not a real request.
pub fn recorder_for(target: Target) -> Arc<dyn Recorder> {
    if target == Target::Fixture {
        return Arc::new(reflex_act::MemoryRecorder::new());
    }
    match paths::log_file()
        .map(|p| reflex_log::RequestLog::open(p, reflex_log::LogOptions::from_env()))
    {
        Some(Ok(log)) => Arc::new(log),
        Some(Err(e)) => {
            eprintln!("warning: request log unavailable ({e}); requests are not logged");
            Arc::new(reflex_act::MemoryRecorder::new())
        }
        None => Arc::new(reflex_act::MemoryRecorder::new()),
    }
}

/// Prints each request record as it is written, then passes it on.
struct PrintingRecorder(Arc<dyn Recorder>);

impl Recorder for PrintingRecorder {
    fn record(&self, record: &ActionRecord) {
        self.0.record(record);
    }

    fn record_request(&self, r: &RequestRecord) {
        println!("{}", record_line(r));
        self.0.record_request(r);
    }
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
        UiEvent::Status(s) if s.is_final() => s.line(),
        UiEvent::Status(_) | UiEvent::Partial(_) => return None,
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
        UiEvent::Reply(t) => format!("reply: {t}"),
        UiEvent::Step(s) => format!("  {s}"),
        UiEvent::Notice(n) => format!("note: {n}"),
        UiEvent::Mode(m) => format!("mode: {m:?}"),
    })
}

struct Built {
    session: Session,
    world: Option<Arc<FixtureWorld>>,
    last: Arc<std::sync::Mutex<Option<Status>>>,
}

fn build_session(o: &Options, config: &Config, lines: &StdinLines) -> Result<Built, String> {
    let mode = mode_for(o, config);
    let confirmer = Arc::new(TerminalConfirmer::new(
        lines.clone(),
        Duration::from_millis(config.confirm_countdown_ms),
    ));
    let recorder: Arc<dyn Recorder> = Arc::new(PrintingRecorder(recorder_for(o.target)));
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
    let fb = fallback::build(&config.fallback);
    if config.fallback.provider != crate::config::FallbackProvider::None {
        eprintln!("note: {}", fb.note);
    }
    parts.planner = fb.planner;
    let session = Session::new(parts, sink).map_err(|e| e.to_string())?;
    Ok(Built {
        session,
        world,
        last,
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
            if one_request(&mut b, &text) {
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
        other => {
            eprintln!("reflex: unknown command {other:?}\n\n{USAGE}");
            2
        }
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
    /// The status line for the menu. Speech is optional: a missing helper,
    /// missing models or no microphone permission is a status, never an
    /// error at start.
    status: Option<crate::protocol::SpeechInfo>,
}

#[cfg(target_os = "macos")]
fn speech() -> Speech {
    speech_from(reflex_voice::TranscriberConfig::default())
}

#[cfg(target_os = "macos")]
fn speech_from(config: reflex_voice::TranscriberConfig) -> Speech {
    use crate::protocol::{SpeechInfo, SpeechState};
    use reflex_voice::LocalTranscriber;
    match LocalTranscriber::new(config) {
        Ok(t) => {
            let t = Arc::new(t);
            let (errors, ready, sounds) = (t.clone(), t.clone(), t.clone());
            Speech {
                transcriber: Some(t),
                error: Some(Arc::new(move || errors.take_error().map(|e| e.to_string()))),
                sound_wait: Some(Arc::new(move |d| sounds.wait_utterance_sound(d))),
                ready: Some(Box::new(move || {
                    ready
                        .wait_ready(Duration::from_secs(120))
                        .map_err(|e| e.to_string())
                })),
                notes: vec![SPEECH_GAP.into()],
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

/// The known gap of the speech crate, shown in the hello and by `doctor`.
pub const SPEECH_GAP: &str =
    "known gap: about 0.3 s of audio after the talk key goes down is lost while the microphone opens";

fn serve_command(o: &Options) -> i32 {
    let config = load_config();
    let mode = mode_for(o, &config);
    let target = o.target;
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
    #[cfg(target_os = "macos")]
    let sp = if target == Target::Mac {
        speech()
    } else {
        fixture_speech()
    };
    #[cfg(not(target_os = "macos"))]
    let sp = fixture_speech();
    let Speech {
        transcriber,
        error: speech_error,
        sound_wait,
        ready: speech_ready,
        notes: speech_notes,
        status: speech_status,
    } = sp;
    notes.extend(speech_notes);
    let fb = fallback::build(&config.fallback);
    let has_fallback = config.fallback.provider != crate::config::FallbackProvider::None;
    if has_fallback {
        notes.push(fb.note.clone());
    }
    let info = crate::serve::ServeInfo {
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
    };
    let planner = fb.planner;
    let (vocab_planner, forms) = (fb.vocab_planner, fb.forms);
    let project_dirs = config.project_paths();
    let countdown_ms = config.confirm_countdown_ms;
    let stdin = std::io::stdin().lock();
    let result = crate::serve::serve(stdin, std::io::stdout(), info, move |confirmer| {
        let recorder = recorder_for(target);
        let mut parts = match target {
            Target::Fixture => {
                setup::fixture_parts(Arc::new(FixtureWorld::new()), mode, confirmer, recorder)?
            }
            Target::Mac => {
                #[cfg(target_os = "macos")]
                {
                    let apps = setup::installed_apps();
                    let loader = DiskLoader::new(
                        db_path(),
                        paths::support_dir().map(|d| reflex_store::UserFiles::in_dir(&d)),
                        apps.clone(),
                    )?;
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
        parts.speech_error = speech_error;
        parts.sound_wait = sound_wait;
        parts.planner = planner;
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
    let mut hidden = 0;
    println!("routines:");
    for r in &routines {
        if !o.all && r.id.as_str().starts_with("open.") {
            hidden += 1;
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
    0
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
    }

    #[test]
    fn dry_run_is_the_default() {
        let o = parse(&args(&["run", "x"])).unwrap();
        assert_eq!(mode_for(&o, &Config::default()), ExecMode::DryRun);
        let o = parse(&args(&["--real", "run", "x"])).unwrap();
        assert_eq!(mode_for(&o, &Config::default()), ExecMode::Drive);
        let real = Config {
            start_mode: StartMode::Real,
            ..Config::default()
        };
        let o = parse(&args(&["--dry", "run", "x"])).unwrap();
        assert_eq!(mode_for(&o, &real), ExecMode::DryRun);
    }
}
