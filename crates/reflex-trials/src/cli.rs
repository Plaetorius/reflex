//! The commands.

use super::Args;
use reflex_trials::apps::{self, AppSpec};

/// The apps named on the command line, or all of them.
fn chosen(args: &Args) -> Result<Vec<AppSpec>, String> {
    if args.apps.is_empty() {
        return Ok(apps::ALL.to_vec());
    }
    args.apps
        .iter()
        .map(|k| {
            apps::spec(k).ok_or_else(|| {
                format!("{k:?} is not in scope (fixture, notes, obsidian, calendar; a browser trial is deferred)")
            })
        })
        .collect()
}

/// `validate`: loads every trial file with reflex-store's parser and prints
/// its routines and routes. Touches no app.
pub fn validate() -> Result<(), String> {
    for t in reflex_trials::trials::TRIALS {
        print!("{}", reflex_trials::trials::describe(&t)?);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub use mac::{act, check, observe};

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use reflex_act::{Executor, MemoryRecorder, RunContext, RunStatus};
    use reflex_trials::cleanup;
    use reflex_trials::confirm::TrialConfirmer;
    use reflex_trials::host::{permissions, Host};
    use reflex_trials::observe::{observe as observe_app, Caps, Observation, ObserveConfig};
    use reflex_trials::report::{self, Saved, MACHINE};
    use reflex_trials::shape::{focus_dump, modal_count, shape_dump, structure_dump};
    use reflex_trials::trials::{
        act_table, latency_table, load, load_extras, load_extras_file, load_map, run_once,
        step_lines, summarize, trial_for, RunResult, RunSpec, MARK,
    };
    use reflex_types::{
        now_unix_ms, AppId, AxSource, CancelToken, ExecMode, Route, Routine, SlotValues, Step,
        StepAction, Tier,
    };
    use std::sync::Arc;
    use std::time::Duration;

    /// `MacAx` limits: the defaults, or those given on the command line.
    pub(super) fn ax_config(args: &Args) -> reflex_ax::MacAxConfig {
        let mut c = reflex_ax::MacAxConfig::default();
        if let Some(ms) = args.budget_ms {
            c.snapshot_budget = Duration::from_millis(ms);
        }
        if let Some(n) = args.max_nodes {
            c.max_nodes = n;
        }
        c
    }

    /// `check`: one read-only verdict for `reflex-bench compare run
    /// --check-cmd`. Reads the app's tree once with raised limits (see
    /// [`reflex_trials::check`]); never posts input, never launches or
    /// brings an app forward. Prints one word; the exit status is the
    /// answer.
    pub fn check(args: &Args) -> Result<reflex_trials::check::Verdict, String> {
        use reflex_trials::check::{self, MAX_NODES, SNAPSHOT_BUDGET};
        let app = args.app.as_deref().ok_or("check needs --app")?;
        let predicate = args.predicate.as_deref().ok_or("check needs --predicate")?;
        if !permissions().accessibility {
            return Err("this process lacks the Accessibility permission".into());
        }
        let mut config = reflex_ax::MacAxConfig {
            max_nodes: MAX_NODES,
            snapshot_budget: SNAPSHOT_BUDGET,
            ..Default::default()
        };
        if let Some(ms) = args.budget_ms {
            config.snapshot_budget = Duration::from_millis(ms);
        }
        if let Some(n) = args.max_nodes {
            config.max_nodes = n;
        }
        let ax = reflex_ax::MacAx::with_config(config);
        let id = check::app_id(app);
        // 1. A targeted read stops once the named elements are found; an
        //    answer it cannot give (unsupported, unknown, a read error)
        //    falls back to the snapshot.
        let p = check::parse(predicate)?;
        let verdict = match ax.quick_eval(&id, &p) {
            Some(Ok(true)) => check::Verdict::Holds,
            Some(Ok(false)) => check::Verdict::DoesNotHold,
            Some(Err(_)) | None => check::check(&ax, &id, predicate)?,
        };
        println!("{}", verdict.word());
        Ok(verdict)
    }

    /// `observe`: phase 1, read-only.
    pub fn observe(args: &Args) -> Result<(), String> {
        let perms = permissions();
        if !perms.accessibility {
            return Err("this process lacks the Accessibility permission".into());
        }
        let host = Host::with_config(ax_config(args));
        let cfg = host.ax.config();
        let caps = Caps {
            max_nodes: cfg.max_nodes,
            max_depth: cfg.max_depth,
            budget: cfg.snapshot_budget,
        };
        let front_before = host.frontmost();
        let mut all: Vec<Observation> = Vec::new();
        let mut stop: Option<String> = None;
        for spec in chosen(args)? {
            let app = AppId::from(spec.bundle_id);
            if spec.key == "fixture" {
                let bundle = fixture_bundle();
                if !bundle.exists() {
                    eprintln!("fixture: build this crate's copy first: crates/fixture-app/scripts/bundle.sh target/reflex-trials");
                    continue;
                }
                host.pin_fixture(&bundle);
            }
            let running = host.is_running(spec.bundle_id);
            let mut ready = None;
            if !running {
                match host.launch_hidden(spec.bundle_id, Duration::from_secs(20)) {
                    Ok(r) => ready = r,
                    Err(e) => {
                        eprintln!("{}: {e}", spec.key);
                        continue;
                    }
                }
            }
            let launched = !running;
            if spec.key == "fixture" {
                host.pin_fixture_pid();
            }
            let mut notes = Vec::new();
            if launched && ready.is_none() {
                notes.push("no window within 20 s of the hidden launch".to_owned());
            }
            let front_now = host.frontmost();
            if launched && front_now != front_before {
                notes.push("the hidden launch changed the frontmost app".to_owned());
            }
            let system_frontmost = front_now
                .map(|f| f.as_str().eq_ignore_ascii_case(spec.bundle_id) || f.as_str() == spec.key);
            // Limit 7: stop at an unexpected dialog.
            let first = host.ax.snapshot(&app).ok();
            if let Some(t) = &first {
                let d = modal_count(t);
                if d > 0 {
                    stop = Some(format!("{}: {d} dialog(s) or sheet(s) present", spec.key));
                }
            }
            let config = ObserveConfig {
                snapshots: if stop.is_some() { 1 } else { args.snapshots },
                idle: Duration::from_secs(if stop.is_some() { 0 } else { args.idle_secs }),
                probes: spec.probes.to_vec(),
                caps,
                interval: Duration::from_millis(args.interval_ms),
            };
            let mut obs = observe_app(&*host.ax, spec.key, spec.bundle_id, &app, &config);
            obs.launched_by_trial = launched;
            obs.system_frontmost = system_frontmost;
            obs.ready_ms = ready.map(|d| d.as_millis() as u64);
            obs.notes.extend(notes);
            if let Some(roles) = &args.find_roles {
                if let Ok(t) = host.ax.snapshot(&app) {
                    let roles: Vec<&str> = roles.split(',').collect();
                    println!(
                        "\n# paths to {roles:?} in {} (shape only)\n{}",
                        spec.key,
                        reflex_trials::shape::role_paths(&t, &roles, 600)
                    );
                }
            }
            if args.dump {
                if let Ok(t) = host.ax.snapshot(&app) {
                    println!(
                        "\n# shape of {} (shape only)\n{}",
                        spec.key,
                        shape_dump(&t, 1500, 4)
                    );
                }
            }
            if launched {
                let gone = host.quit_and_wait(spec.bundle_id, Duration::from_secs(15));
                obs.notes.push(if gone {
                    "quit after observing (the trial launched it)".into()
                } else {
                    "asked to quit, still running after 15 s".into()
                });
            }
            all.push(obs);
            if stop.is_some() {
                break;
            }
        }
        let front_after = host.frontmost();
        println!("\n{}", report::observe_table(&all));
        for o in &all {
            print!("{}", report::observe_details(o));
        }
        println!(
            "\nfrontmost app unchanged by the run: {}",
            if front_after == front_before {
                "yes"
            } else {
                "NO"
            }
        );
        if let Some(s) = &stop {
            println!("STOPPED: {s}");
        }
        let command = "cargo run -p reflex-trials -- observe --i-understand-this-drives-real-apps";
        let name = match &args.tag {
            Some(t) => format!(
                "observe-{}.json",
                t.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "")
            ),
            None => "observe.json".to_owned(),
        };
        let mut command = command.to_owned();
        for (flag, v) in [
            ("--budget-ms", args.budget_ms.map(|v| v.to_string())),
            ("--max-nodes", args.max_nodes.map(|v| v.to_string())),
            (
                "--interval-ms",
                (args.interval_ms > 0).then(|| args.interval_ms.to_string()),
            ),
            ("--snapshots", Some(args.snapshots.to_string())),
        ] {
            if let Some(v) = v {
                command.push_str(&format!(" {flag} {v}"));
            }
        }
        let path = report::save(
            &name,
            &Saved {
                command: &command,
                machine: MACHINE,
                measured_unix_ms: now_unix_ms(),
                results: &all,
            },
        )?;
        println!("saved {path}");
        Ok(())
    }

    /// The fixture copy this crate uses (rule 11): built with
    /// `crates/fixture-app/scripts/bundle.sh target/reflex-trials`.
    fn fixture_bundle() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/reflex-trials/Fixture.app")
    }

    /// A one-step routine built in code for the runner's own clean-up.
    fn utility(id: &str, step: Step) -> Routine {
        Routine {
            id: id.into(),
            triggers: vec![id.to_owned()],
            negatives: Vec::new(),
            opposites: Vec::new(),
            slots: Default::default(),
            goal: None,
            verb: None,
            reversible: true,
            routes: vec![Route::Ui { steps: vec![step] }],
            stats: Default::default(),
            valid_for: None,
            source: Default::default(),
            status: Default::default(),
            thresholds: Default::default(),
            promotion: Default::default(),
        }
    }

    /// Runs a clean-up routine through the executor; true when it ended
    /// done.
    fn run_utility(exec: &Executor, routine: &Routine, app: &AppId) -> bool {
        let ctx = RunContext::new(routine.id.as_str(), routine.id.as_str(), Tier::Reflex)
            .with_app(app.clone());
        let out = exec.run_routine(routine, &SlotValues::new(), &ctx, &CancelToken::new());
        matches!(out.status, RunStatus::Done)
    }

    /// Refuses when the login window is in front (the screen is locked):
    /// real input would go nowhere, or to the lock screen.
    fn screen_unlocked() -> Result<(), String> {
        let front = std::process::Command::new("lsappinfo")
            .arg("front")
            .output()
            .map_err(|e| format!("lsappinfo front: {}", e.kind()))?;
        let asn = String::from_utf8_lossy(&front.stdout).trim().to_owned();
        let info = std::process::Command::new("lsappinfo")
            .args(["info", "-only", "bundleid", &asn])
            .output()
            .map_err(|e| format!("lsappinfo info: {}", e.kind()))?;
        let text = String::from_utf8_lossy(&info.stdout);
        if text.contains("com.apple.loginwindow") {
            return Err(
                "the screen is locked (loginwindow is in front); stopped before any input".into(),
            );
        }
        if asn.is_empty() || !info.status.success() {
            return Err(
                "could not tell whether the screen is locked; stopped before any input".into(),
            );
        }
        Ok(())
    }

    /// Removes what this run created and marked (see
    /// `reflex_trials::cleanup`): Obsidian files to the Trash, Notes notes
    /// to Recently Deleted. Only this run's own markers are used.
    fn remove_artifacts(runs: &[RunResult]) -> cleanup::Report {
        let mut report = cleanup::Report::default();
        let markers_of = |app: &str| -> Vec<String> {
            runs.iter()
                .filter(|r| r.app == app && r.mode == "drive")
                .flat_map(|r| std::iter::once(r.marker.clone()).chain(r.extra_markers.clone()))
                .filter(|m| cleanup::is_marker(m))
                .collect()
        };
        let obsidian = markers_of("obsidian");
        let obsidian_ran = runs
            .iter()
            .any(|r| r.app == "obsidian" && r.mode == "drive");
        if obsidian_ran {
            // Obsidian writes a note a moment after the last keystroke.
            std::thread::sleep(Duration::from_secs(3));
            let since = runs
                .iter()
                .filter(|r| r.app == "obsidian")
                .map(|r| r.started_unix_ms)
                .min()
                .map(|ms| std::time::UNIX_EPOCH + Duration::from_millis(ms.saturating_sub(1)));
            match (cleanup::open_obsidian_vaults(), cleanup::trash_dir(), since) {
                (Ok(vaults), Some(trash), Some(since)) => {
                    for v in vaults {
                        let sel = cleanup::select(&v, &obsidian, since);
                        report.left_new += sel.left_new;
                        for c in sel.chosen {
                            let done = cleanup::move_to_trash(&c.path, &trash).is_ok();
                            report.items.push(cleanup::Trashed {
                                app: "obsidian".into(),
                                reason: c.reason,
                                marker: c.marker,
                                done,
                            });
                        }
                    }
                }
                (Err(e), _, _) => report.errors.push(e),
                _ => report
                    .errors
                    .push("obsidian: no trash folder or no run start".into()),
            }
        }
        let notes = markers_of("notes");
        if !notes.is_empty() {
            match cleanup::delete_notes(&notes) {
                Ok(n) => report.notes_deleted = n,
                Err(e) => report.errors.push(format!("notes: {e}")),
            }
        }
        report
    }

    fn artifacts_text(r: &cleanup::Report) -> String {
        let mut out = String::from("artifacts removed:\n");
        for i in &r.items {
            out.push_str(&format!(
                "  {} {:?} marker={} {}\n",
                i.app,
                i.reason,
                i.marker.as_deref().unwrap_or("-"),
                if i.done {
                    "moved to Trash"
                } else {
                    "NOT moved (left)"
                }
            ));
        }
        out.push_str(&format!(
            "  notes deleted to Recently Deleted: {}; new files left (not ours): {}; errors: {}\n",
            r.notes_deleted,
            r.left_new,
            if r.errors.is_empty() {
                "none".into()
            } else {
                r.errors.join("; ")
            }
        ));
        out
    }

    /// Confirmations a map trial approves: Return in a search or palette
    /// field (the gate asks because the effect of a submit is unknown). The
    /// map routines that press it run only in Obsidian, Notes and Calendar
    /// and open, search or switch views. Each approval is still reported.
    const MAP_APPROVALS: &[reflex_trials::confirm::Approval] = &[
        reflex_trials::confirm::Approval {
            prefix: "Press return",
            why: "Return in a palette, switcher or date field of a trial app",
        },
        reflex_trials::confirm::Approval {
            prefix: "Press ctrl+cmd+s",
            why: "Notes' show/hide folders shortcut (the gate asks for every ctrl chord)",
        },
        reflex_trials::confirm::Approval {
            prefix: "Press enter",
            why: "Return in a palette, switcher or date field of a trial app",
        },
    ];

    /// `act`: phase 2. Dry run unless `--real`.
    pub fn act(args: &Args) -> Result<(), String> {
        let perms = permissions();
        if !perms.accessibility {
            return Err("this process lacks the Accessibility permission".into());
        }
        if args.real && !perms.input_monitoring {
            return Err("--real needs Input Monitoring (the stop key)".into());
        }
        if args.real {
            screen_unlocked()?;
        }
        let mode = if args.real {
            ExecMode::Drive
        } else {
            ExecMode::DryRun
        };
        let mut host = Host::with_config(ax_config(args));
        let recorder = Arc::new(MemoryRecorder::new());
        let front_before = host.frontmost();
        let mut runs: Vec<RunResult> = Vec::new();
        let mut cleanup: Vec<String> = Vec::new();
        let mut stopped: Option<String> = None;
        'apps: for spec in chosen(args)? {
            let Some(trial) = trial_for(spec.key) else {
                continue;
            };
            let app = AppId::from(spec.bundle_id);
            if spec.key == "fixture" {
                let bundle = fixture_bundle();
                if !bundle.exists() {
                    eprintln!("fixture: build this crate's copy first: crates/fixture-app/scripts/bundle.sh target/reflex-trials");
                    continue;
                }
                host.pin_fixture(&bundle);
            }
            let running_before = host.is_running(spec.bundle_id);
            if spec.key == "fixture" {
                // Reader and sink must read the same copy: start ours
                // hidden when it is not running, then pin both to it.
                if !running_before && args.real {
                    host.launch_hidden(spec.bundle_id, Duration::from_secs(20))?;
                }
                if host.pin_fixture_pid().is_none() && args.real {
                    return Err("fixture: this crate's copy did not start".into());
                }
            } else if !running_before && args.real {
                // Start it hidden first, so the routine's first step is the
                // MVP's "bring forward a running app" and a slow cold start
                // is not counted as the trial's time-to-done.
                match host.launch_hidden(spec.bundle_id, Duration::from_secs(30)) {
                    Ok(Some(d)) => println!(
                        "  {}: hidden launch, window after {} ms",
                        spec.key,
                        d.as_millis()
                    ),
                    Ok(None) => println!("  {}: hidden launch, no window within 30 s", spec.key),
                    Err(e) => return Err(format!("{}: {e}", spec.key)),
                }
            }
            let (routines, extras) = if args.map {
                let (rs, _) = load_map(spec.key, spec.bundle_id)?;
                let extras_file = format!("{}-map.yaml", spec.key);
                let ex = if reflex_trials::trials::trials_dir()
                    .join(&extras_file)
                    .exists()
                {
                    load_extras_file(&extras_file)?
                } else {
                    Default::default()
                };
                (rs, ex)
            } else {
                (load(&trial)?.0, load_extras(&trial)?)
            };
            let approvals: &[reflex_trials::confirm::Approval] = if args.map {
                MAP_APPROVALS
            } else {
                trial.approvals
            };
            'routes: for routine in &routines {
                if args.routines.as_ref().is_some_and(|f| {
                    !f.split(',')
                        .any(|one| routine.id.as_str().ends_with(one.trim()))
                }) {
                    continue;
                }
                for route in 0..routine.routes.len() {
                    if args.routes.as_ref().is_some_and(|r| !r.contains(&route)) {
                        continue;
                    }
                    let mut failures = 0;
                    for run in 1..=args.runs.max(1) {
                        if args.open_first
                            && args.real
                            && spec.real
                            && host.frontmost().as_ref().map(|f| f.as_str()) != Some(spec.bundle_id)
                        {
                            // Outside the executor, reported: LaunchServices'
                            // `open -b`, which brings an allowed app forward
                            // when the executor's activation is refused.
                            let _ = std::process::Command::new("open")
                                .args(["-b", spec.bundle_id])
                                .status();
                            let front = (0..30).any(|_| {
                                std::thread::sleep(Duration::from_millis(100));
                                host.frontmost().as_ref().map(|f| f.as_str())
                                    == Some(spec.bundle_id)
                            });
                            println!(
                                "  open-first: open -b {} -> frontmost {front}",
                                spec.bundle_id
                            );
                        }
                        let confirmer = Arc::new(TrialConfirmer::new(approvals));
                        let exec = host.executor(mode, confirmer.clone(), recorder.clone());
                        let r = run_once(
                            &exec,
                            &*host.ax,
                            &confirmer,
                            &RunSpec {
                                trial: &trial,
                                routine,
                                route,
                                run,
                                app: app.clone(),
                                front_before: front_before.clone(),
                                extras: extras
                                    .get(routine.id.as_str())
                                    .cloned()
                                    .unwrap_or_default(),
                                slots: args.slots.clone(),
                                guard: !args.map,
                            },
                        );
                        if spec.key == "fixture" && args.real {
                            host.pin_fixture_pid();
                        }
                        print!("{}", step_lines(&r));
                        if args.dump && args.real && spec.key == "obsidian" {
                            if let Ok(t) = host.ax.snapshot(&app) {
                                print!("{}", focus_dump(&t, 12));
                            }
                        } else if let (Some(roles), true) = (&args.find_roles, args.real) {
                            if let Ok(t) = host.ax.snapshot(&app) {
                                let roles: Vec<&str> = roles.split(',').collect();
                                print!("{}", reflex_trials::shape::role_paths(&t, &roles, 8));
                            }
                        } else if args.dump && run == 1 && args.real {
                            if let Ok(t) = host.ax.snapshot(&app) {
                                if spec.key == "calendar" {
                                    println!(
                                        "{}",
                                        structure_dump(
                                            &t,
                                            &["Toolbar", "RadioGroup", "TabGroup"],
                                            4,
                                            8,
                                            250
                                        )
                                    );
                                } else {
                                    println!("{}", shape_dump(&t, 120, 3));
                                }
                            }
                        }
                        let bad = !r.ok && r.refused.is_none();
                        let unexpected = r.unexpected.clone();
                        runs.push(r);
                        if let Some(u) = unexpected {
                            stopped = Some(format!("{}: {u}", spec.key));
                            break 'routes;
                        }
                        failures = if bad { failures + 1 } else { 0 };
                        if args.real && failures >= 2 {
                            println!("  two failures in a row: next route");
                            break;
                        }
                        if !args.real {
                            break;
                        }
                    }
                }
            }
            if args.real && !running_before && host.is_running(spec.bundle_id) {
                let confirmer = Arc::new(TrialConfirmer::declining());
                let exec = host.executor(mode, confirmer, recorder.clone());
                let quit = utility(
                    "trials.cleanup.quit",
                    Step::new(StepAction::Quit(spec.bundle_id.into())),
                );
                run_utility(&exec, &quit, &app);
                let gone = (0..150).any(|_| {
                    std::thread::sleep(Duration::from_millis(100));
                    !host.is_running(spec.bundle_id)
                });
                cleanup.push(format!(
                    "{}: launched by the trial, quit {}",
                    spec.key,
                    if gone { "done" } else { "asked, still running" }
                ));
            } else {
                cleanup.push(format!(
                    "{}: {} (left running)",
                    spec.key,
                    if running_before {
                        "was running before"
                    } else {
                        "not launched"
                    }
                ));
            }
            if stopped.is_some() {
                break 'apps;
            }
        }
        if args.real {
            if let Some(front) = &front_before {
                if host.frontmost().as_ref() != Some(front) {
                    let confirmer = Arc::new(TrialConfirmer::declining());
                    let exec = host.executor(mode, confirmer, recorder.clone());
                    let back = utility(
                        "trials.cleanup.restore_frontmost",
                        Step::new(StepAction::Launch(front.as_str().into()))
                            .expecting(&format!("frontmost({front})")),
                    );
                    let ok = run_utility(&exec, &back, front);
                    cleanup.push(format!(
                        "previous frontmost app brought back: {}",
                        if ok { "yes" } else { "no" }
                    ));
                }
            }
        }
        let removed = if args.real && !args.keep_artifacts {
            let r = remove_artifacts(&runs);
            println!("{}", artifacts_text(&r));
            Some(r)
        } else {
            None
        };
        let rows = summarize(&runs);
        println!("\n{}", act_table(&rows));
        if runs.iter().any(|r| !r.first_true_ms.is_empty()) {
            println!("{}", latency_table(&runs));
        }
        for c in &cleanup {
            println!("cleanup: {c}");
        }
        if let Some(s) = &stopped {
            println!("STOPPED: {s}");
        }
        let artifacts: Vec<String> = runs
            .iter()
            .filter(|r| r.line_found != "-" && r.line_found != "none")
            .map(|r| {
                format!(
                    "{}: a new note holding a line starting \"{MARK}\" ({})",
                    r.app, r.route
                )
            })
            .collect();
        println!("trial artifacts with the marked line: {}", artifacts.len());
        let mut command = String::from("cargo run -p reflex-trials -- act");
        if !args.apps.is_empty() {
            command.push_str(&format!(" --apps {}", args.apps.join(",")));
        }
        if let Some(r) = &args.routes {
            let r: Vec<String> = r.iter().map(usize::to_string).collect();
            command.push_str(&format!(" --routes {}", r.join(",")));
        }
        if let Some(f) = &args.routines {
            command.push_str(&format!(" --routines {f}"));
        }
        command.push_str(&format!(" --runs {}", args.runs));
        if let Some(b) = args.budget_ms {
            command.push_str(&format!(" --budget-ms {b}"));
        }
        if let Some(n) = args.max_nodes {
            command.push_str(&format!(" --max-nodes {n}"));
        }
        if args.real {
            command.push_str(" --real");
        }
        if args.map {
            command.push_str(" --map");
        }
        if args.open_first {
            command.push_str(" --open-first");
        }
        for (k, v) in &args.slots {
            command.push_str(&format!(" --slot {k}={v:?}"));
        }
        if args.keep_artifacts {
            command.push_str(" --keep-artifacts");
        }
        if let Some(t) = &args.tag {
            command.push_str(&format!(" --tag {t}"));
        }
        command.push_str(" --i-understand-this-drives-real-apps");
        #[derive(serde::Serialize)]
        struct ActResults<'a> {
            summary: &'a [reflex_trials::trials::RouteSummary],
            runs: &'a [RunResult],
            cleanup: &'a [String],
            stopped: &'a Option<String>,
            artifacts_removed: &'a Option<reflex_trials::cleanup::Report>,
        }
        let name = match (&args.tag, args.real) {
            (Some(t), _) => format!(
                "act-{}.json",
                t.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "")
            ),
            (None, true) => "act.json".to_owned(),
            (None, false) => "act-dry-run.json".to_owned(),
        };
        let path = report::save(
            &name,
            &Saved {
                command: &command,
                machine: MACHINE,
                measured_unix_ms: now_unix_ms(),
                results: ActResults {
                    summary: &rows,
                    runs: &runs,
                    cleanup: &cleanup,
                    stopped: &stopped,
                    artifacts_removed: &removed,
                },
            },
        )?;
        println!("saved {path}");
        Ok(())
    }
}
