//! Runs spoken-form generation on a handful of sample names with a real
//! API call, and prints the forms, the tokens and the estimated cost. It
//! needs a key in the Keychain (service `dev.reflex.tier3`, account
//! `anthropic`) or in `ANTHROPIC_API_KEY`; the call is counted by the
//! spend guard and written to its ledger.
//!
//! ```text
//! cargo run -p reflex-plan --features anthropic --example spoken
//! ```
//!
//! The sample includes dependency names, the project's own name, a
//! person's name, an on-screen term and a user term to show they are
//! withheld: only installed app names are sent (D37).

use reflex_plan::anthropic::{
    default_key_source, generate_spoken_forms, AnthropicConfig, AnthropicProvider,
};
use reflex_plan::spoken::SpokenLimits;
use reflex_types::{Term, TermSource};
use std::time::Instant;

fn main() {
    let provider = match AnthropicProvider::new(AnthropicConfig::default(), default_key_source()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let terms = vec![
        Term::new("iTerm2", TermSource::InstalledApp),
        Term::new("Xcode", TermSource::InstalledApp),
        Term::new("TablePlus", TermSource::InstalledApp),
        Term::new("NextJS", TermSource::Project),
        Term::new("serde_json", TermSource::Project),
        Term::new("PyTorch", TermSource::Project),
        Term::new("my-project", TermSource::ProjectName),
        Term::new("Maria Lopez", TermSource::Entity),
        Term::new("Quarterly Plan Draft", TermSource::OnScreen),
        Term::new("myword", TermSource::User),
    ];
    let t0 = Instant::now();
    let out = generate_spoken_forms(&terms, &provider, &SpokenLimits::default());
    let took = t0.elapsed();
    for (name, forms) in &out.forms {
        println!("{name:<12} {}", forms.join(" | "));
    }
    if let Some(e) = &out.error {
        println!("error: {e}");
    }
    println!(
        "sent {} name(s), withheld {}, {} call(s); tokens in {} + cache write {} + cache read {}, out {}; estimated ${:.6}; {took:?} (measured here, {})",
        out.sent,
        out.withheld,
        out.calls,
        out.usage.input_tokens,
        out.usage.cache_creation_input_tokens,
        out.usage.cache_read_input_tokens,
        out.usage.output_tokens,
        out.cost_usd,
        provider.config().model
    );
    if let Ok(r) = provider.guard().report() {
        println!(
            "spend guard: today ${:.4} of ${:.2}, month ${:.4} of ${:.2}",
            r.today_usd, r.limits.per_day_usd, r.month_usd, r.limits.per_month_usd
        );
    }
}
