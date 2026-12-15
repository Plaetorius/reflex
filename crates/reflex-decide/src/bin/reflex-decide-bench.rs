//! Runs the tier 2 benchmark on a decision model and writes a JSON report.
//!
//! With no `--model` it runs the deterministic fake, and says so in the
//! report: its numbers measure the harness, not a model. With the `candle`
//! feature and `--model <gguf> --tokenizer <tokenizer.json>` it runs a real
//! local model read from disk. Nothing here downloads anything.

use reflex_decide::bench::{load_set, run, seed_set, PreparedQuestion};
use reflex_decide::FakeDecider;
use reflex_types::DecisionModel;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
usage: reflex-decide-bench [options]

  --json <path>         where to write the JSON report
                        (default: <temp dir>/reflex-decide-bench.json)
  --routines <path>     routine catalog (default: the seed set built in)
  --questions <path>    labeled JSONL questions (default: the seed set built in)
  --repeat <n>          run the whole set n times (default 1)
  --model <path>        local GGUF model (needs the `candle` feature)
  --tokenizer <path>    tokenizer.json for the model (needs `candle`)
  --template <name>     raw | chatml (default chatml, with `candle`)
  --cpu                 run the model on the CPU instead of Metal
  --temperature <t>     softmax temperature for the logit decider (default 1)
  -h, --help            this text
";

#[derive(Default)]
struct Args {
    json: Option<PathBuf>,
    routines: Option<PathBuf>,
    questions: Option<PathBuf>,
    repeat: usize,
    model: Option<PathBuf>,
    tokenizer: Option<PathBuf>,
    template: Option<String>,
    cpu: bool,
    temperature: f32,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        repeat: 1,
        temperature: 1.0,
        ..Default::default()
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--json" => a.json = Some(value("--json")?.into()),
            "--routines" => a.routines = Some(value("--routines")?.into()),
            "--questions" => a.questions = Some(value("--questions")?.into()),
            "--model" => a.model = Some(value("--model")?.into()),
            "--tokenizer" => a.tokenizer = Some(value("--tokenizer")?.into()),
            "--template" => a.template = Some(value("--template")?),
            "--cpu" => a.cpu = true,
            "--repeat" => {
                a.repeat = value("--repeat")?
                    .parse()
                    .map_err(|e| format!("--repeat: {e}"))?;
                if a.repeat == 0 {
                    return Err("--repeat must be at least 1".into());
                }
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

#[cfg(feature = "candle")]
fn real_model(
    a: &Args,
    model: &std::path::Path,
) -> Result<(Box<dyn DecisionModel>, String), String> {
    use reflex_decide::{CandleBackend, CandleDevice, CandleOptions, LogitDecider, PromptTemplate};
    let tokenizer = a
        .tokenizer
        .as_ref()
        .ok_or("--model needs --tokenizer <tokenizer.json>")?;
    let template = match a.template.as_deref().unwrap_or("chatml") {
        "raw" => PromptTemplate::Raw,
        "chatml" => PromptTemplate::ChatMl,
        other => return Err(format!("unknown template {other:?}")),
    };
    let options = CandleOptions {
        device: if a.cpu {
            CandleDevice::Cpu
        } else {
            CandleDevice::Metal
        },
        template,
        ..Default::default()
    };
    let backend = CandleBackend::load(model, tokenizer, options).map_err(|e| e.to_string())?;
    let decider = LogitDecider::new(backend).with_temperature(a.temperature);
    Ok((
        Box::new(decider),
        "real local model, measured by this run".to_owned(),
    ))
}

#[cfg(not(feature = "candle"))]
fn real_model(
    _a: &Args,
    _model: &std::path::Path,
) -> Result<(Box<dyn DecisionModel>, String), String> {
    Err(
        "this binary was built without the `candle` feature; rebuild with \
         `--features candle` to run a real model"
            .into(),
    )
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) if e.is_empty() => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("error: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    let set: Vec<PreparedQuestion> = match (&args.routines, &args.questions) {
        (Some(r), Some(q)) => load_set(r, q),
        _ => seed_set(),
    }
    .unwrap_or_else(|e| {
        eprintln!("error: {e}");
        std::process::exit(2);
    });

    let (model, note): (Box<dyn DecisionModel>, String) = match &args.model {
        Some(path) => match real_model(&args, path) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        },
        None => (
            Box::new(FakeDecider::new()),
            "FAKE model (keyword heuristic): these numbers measure the harness, not a \
             decision model"
                .to_owned(),
        ),
    };

    let repeated: Vec<PreparedQuestion> = (0..args.repeat).flat_map(|_| set.clone()).collect();
    let report = run(model.as_ref(), &repeated, &note);
    print!("{}", report.to_table());

    let path = args
        .json
        .unwrap_or_else(|| std::env::temp_dir().join("reflex-decide-bench.json"));
    if let Err(e) = report.write_json(&path) {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    println!("json report: {}", path.display());
    ExitCode::SUCCESS
}
