//! Runs the tier 2 benchmark on a decision model and writes a JSON report.
//!
//! With no `--model` it runs the deterministic fake, and says so in the
//! report: its numbers measure the harness, not a model. With `--model
//! <gguf>` it runs a real local model read from disk, through llama.cpp
//! (`--runtime llama`, needs the `llama` feature) or candle (`--runtime
//! candle`, needs the `candle` feature and `--tokenizer`). Nothing here
//! downloads anything.
//!
//! By default every question is asked twice, unrestricted and restricted to
//! its verb frame, and both results are reported (`--restriction`).

use reflex_decide::bench::{
    display_path, load_set, redact_home, run_mode, seed_set, warm_up, PreparedQuestion, RunMode,
    Weights,
};
use reflex_decide::{FakeDecider, PromptStyle, PromptTemplate};
use reflex_types::DecisionModel;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

const USAGE: &str = "\
usage: reflex-decide-bench [options]

  --json <path>         where to write the JSON report
                        (default: <temp dir>/reflex-decide-bench.json)
  --routines <path>     routine catalog (default: the seed set built in)
  --questions <path>    labeled JSONL questions (default: the seed set built in)
  --frames <path>       verb frames the questions name (default: built in)
  --restriction <mode>  off | on | both (default both): ask unrestricted,
                        restricted to the verb frame, or both
  --repeat <n>          run the whole set n times (default 1)
  --model <path>        local GGUF model
  --model-repo <id>     Hugging Face repository of the model, for the report
  --model-revision <r>  its revision, for the report
  --runtime <name>      llama | candle (default llama)
  --tokenizer <path>    tokenizer.json for the model (candle only)
  --template <name>     raw | chatml (default chatml)
  --style <name>        letter | slot (default letter; slot is the
                        SII-Decision answer-slot format)
  --prefix-cache        reuse the KV cache of the common prompt prefix (llama)
  --cpu                 run the model on the CPU instead of Metal
  --warmup <n>          untimed calls before the run (default 3 with a model)
  --temperature <t>     softmax temperature for the logit decider (default 1)
  -h, --help            this text
";

#[derive(Default)]
struct Args {
    json: Option<PathBuf>,
    routines: Option<PathBuf>,
    questions: Option<PathBuf>,
    frames: Option<PathBuf>,
    restriction: Vec<RunMode>,
    repeat: usize,
    model: Option<PathBuf>,
    model_repo: Option<String>,
    model_revision: Option<String>,
    runtime: Option<String>,
    tokenizer: Option<PathBuf>,
    template: PromptTemplate,
    style: PromptStyle,
    prefix_cache: bool,
    cpu: bool,
    warmup: Option<usize>,
    temperature: f32,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        repeat: 1,
        temperature: 1.0,
        restriction: vec![RunMode::Unrestricted, RunMode::Restricted],
        ..Default::default()
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--json" => a.json = Some(value("--json")?.into()),
            "--routines" => a.routines = Some(value("--routines")?.into()),
            "--questions" => a.questions = Some(value("--questions")?.into()),
            "--frames" => a.frames = Some(value("--frames")?.into()),
            "--restriction" => {
                a.restriction = match value("--restriction")?.as_str() {
                    "off" => vec![RunMode::Unrestricted],
                    "on" => vec![RunMode::Restricted],
                    "both" => vec![RunMode::Unrestricted, RunMode::Restricted],
                    other => return Err(format!("unknown restriction mode {other:?}")),
                }
            }
            "--model" => a.model = Some(value("--model")?.into()),
            "--model-repo" => a.model_repo = Some(value("--model-repo")?),
            "--model-revision" => a.model_revision = Some(value("--model-revision")?),
            "--runtime" => a.runtime = Some(value("--runtime")?),
            "--tokenizer" => a.tokenizer = Some(value("--tokenizer")?.into()),
            "--template" => {
                a.template = match value("--template")?.as_str() {
                    "raw" => PromptTemplate::Raw,
                    "chatml" => PromptTemplate::ChatMl,
                    other => return Err(format!("unknown template {other:?}")),
                }
            }
            "--style" => {
                a.style = match value("--style")?.as_str() {
                    "letter" => PromptStyle::Letter,
                    "slot" => PromptStyle::AnswerSlot,
                    other => return Err(format!("unknown style {other:?}")),
                }
            }
            "--prefix-cache" => a.prefix_cache = true,
            "--cpu" => a.cpu = true,
            "--repeat" => {
                a.repeat = value("--repeat")?
                    .parse()
                    .map_err(|e| format!("--repeat: {e}"))?;
                if a.repeat == 0 {
                    return Err("--repeat must be at least 1".into());
                }
            }
            "--warmup" => {
                a.warmup = Some(
                    value("--warmup")?
                        .parse()
                        .map_err(|e| format!("--warmup: {e}"))?,
                )
            }
            "--temperature" => {
                a.temperature = value("--temperature")?
                    .parse()
                    .map_err(|e| format!("--temperature: {e}"))?;
            }
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    if a.routines.is_some() != a.questions.is_some() {
        return Err("--routines and --questions go together".into());
    }
    Ok(a)
}

type Loaded = Box<dyn DecisionModel>;

#[cfg(feature = "llama")]
fn load_llama(a: &Args, model: &std::path::Path) -> Result<Loaded, String> {
    use reflex_decide::{LlamaCppBackend, LlamaOptions, LogitDecider};
    let options = LlamaOptions {
        gpu_layers: if a.cpu { 0 } else { u32::MAX },
        template: a.template,
        prefix_cache: a.prefix_cache,
        ..Default::default()
    };
    let backend = LlamaCppBackend::load(model, options).map_err(|e| e.to_string())?;
    Ok(Box::new(
        LogitDecider::new(backend)
            .with_temperature(a.temperature)
            .with_style(a.style),
    ))
}

#[cfg(not(feature = "llama"))]
fn load_llama(_a: &Args, _model: &std::path::Path) -> Result<Loaded, String> {
    Err(
        "this binary was built without the `llama` feature; rebuild with \
         `--features llama` to run a model on llama.cpp, or use `--runtime candle` \
         with `--features candle`"
            .into(),
    )
}

#[cfg(feature = "candle")]
fn load_candle(a: &Args, model: &std::path::Path) -> Result<Loaded, String> {
    use reflex_decide::{CandleBackend, CandleDevice, CandleOptions, LogitDecider};
    let tokenizer = a
        .tokenizer
        .as_ref()
        .ok_or("--runtime candle needs --tokenizer <tokenizer.json>")?;
    let options = CandleOptions {
        device: if a.cpu {
            CandleDevice::Cpu
        } else {
            CandleDevice::Metal
        },
        template: a.template,
        ..Default::default()
    };
    let backend = CandleBackend::load(model, tokenizer, options).map_err(|e| e.to_string())?;
    Ok(Box::new(
        LogitDecider::new(backend)
            .with_temperature(a.temperature)
            .with_style(a.style),
    ))
}

#[cfg(not(feature = "candle"))]
fn load_candle(_a: &Args, _model: &std::path::Path) -> Result<Loaded, String> {
    Err(
        "this binary was built without the `candle` feature; rebuild with \
         `--features candle` to run a model on candle"
            .into(),
    )
}

/// The home directory, so that nothing this binary prints or writes holds
/// an absolute path with the account name in it.
fn home() -> Option<String> {
    std::env::var("HOME").ok().filter(|h| h.len() > 1)
}

/// Prints an error with the home directory written as `~`.
fn fail(e: &dyn std::fmt::Display) {
    eprintln!("error: {}", redact_home(&e.to_string(), home().as_deref()));
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) if e.is_empty() => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            fail(&e);
            eprintln!("\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    let set: Vec<PreparedQuestion> = match (&args.routines, &args.questions) {
        (Some(r), Some(q)) => load_set(r, args.frames.as_deref(), q),
        _ => seed_set(),
    }
    .unwrap_or_else(|e| {
        fail(&e);
        std::process::exit(2);
    });

    let mut load_ms = None;
    let (model, note): (Loaded, String) = match &args.model {
        Some(path) => {
            let start = Instant::now();
            let loaded = match args.runtime.as_deref().unwrap_or("llama") {
                "llama" => load_llama(&args, path),
                "candle" => load_candle(&args, path),
                other => Err(format!("unknown runtime {other:?}")),
            };
            match loaded {
                Ok(m) => {
                    load_ms = Some(start.elapsed().as_secs_f64() * 1000.0);
                    (m, "real local model, measured by this run".to_owned())
                }
                Err(e) => {
                    fail(&e);
                    return ExitCode::from(2);
                }
            }
        }
        None => (
            Box::new(FakeDecider::new()),
            "FAKE model (keyword heuristic): these numbers measure the harness, not a \
             decision model"
                .to_owned(),
        ),
    };

    let warmup_calls = args
        .warmup
        .unwrap_or(if args.model.is_some() { 3 } else { 0 });
    let warmup = (warmup_calls > 0).then(|| warm_up(model.as_ref(), &set, warmup_calls));

    let repeated: Vec<PreparedQuestion> = (0..args.repeat).flat_map(|_| set.clone()).collect();
    // Every path argument is shown from `~` or cut to its file name.
    let home = home();
    let command = std::iter::once("reflex-decide-bench".to_owned())
        .chain(
            std::env::args()
                .skip(1)
                .map(|a| display_path(&a, home.as_deref())),
        )
        .collect::<Vec<_>>()
        .join(" ");
    let weights = args.model.as_ref().map(|m| Weights {
        file: m
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default(),
        repo: args.model_repo.clone(),
        revision: args.model_revision.clone(),
    });
    let mut reports = args.restriction.iter().map(|&mode| {
        let mut r = run_mode(model.as_ref(), &repeated, &note, mode);
        r.set_size = set.len();
        r.load_ms = load_ms;
        r.warmup = warmup.clone();
        r.command = Some(command.clone());
        r.weights = weights.clone();
        r
    });
    let Some(mut report) = reports.next() else {
        return ExitCode::FAILURE;
    };
    report.restricted = reports.next().map(Box::new);
    print!("{}", report.to_table());

    let path = args
        .json
        .unwrap_or_else(|| std::env::temp_dir().join("reflex-decide-bench.json"));
    if let Err(e) = report.write_json(&path) {
        fail(&e);
        return ExitCode::FAILURE;
    }
    println!(
        "json report: {}",
        display_path(&path.to_string_lossy(), home.as_deref())
    );
    ExitCode::SUCCESS
}
