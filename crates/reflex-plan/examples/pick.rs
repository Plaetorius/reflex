//! Asks Claude which of a few sample routines a request means, with one
//! real API call per request, and prints the pick, the tokens, the
//! estimated cost and the time. It needs a key in the Keychain (service
//! `dev.reflex.tier3`, account `anthropic`) or in `ANTHROPIC_API_KEY`; the
//! call is counted by the spend guard and written to its ledger. Not run
//! by the tests.
//!
//! ```text
//! cargo run -p reflex-plan --features anthropic --example pick -- "show me this week"
//! ```

use reflex_plan::anthropic::{default_key_source, AnthropicConfig, AnthropicProvider};
use reflex_plan::pick::RoutineOption;
use reflex_types::CancelToken;
use std::time::Instant;

fn option(id: &str, sentence: &str, phrases: &[&str], slots: &[&str]) -> RoutineOption {
    RoutineOption {
        id: id.into(),
        sentence: sentence.into(),
        phrases: phrases.iter().map(|p| p.to_string()).collect(),
        slots: slots.iter().map(|s| s.to_string()).collect(),
    }
}

fn main() {
    let request: String = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    if request.trim().is_empty() {
        eprintln!("usage: pick <request>");
        std::process::exit(2);
    }
    let provider = match AnthropicProvider::new(AnthropicConfig::default(), default_key_source()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let options = [
        option(
            "calendar.week",
            "Show the week view in Calendar",
            &["show my week", "week view", "calendar this week"],
            &[],
        ),
        option(
            "notes.new",
            "Create a note with a title in Notes",
            &["new note called {title}", "make a note {title}"],
            &["title"],
        ),
        option(
            "obsidian.search",
            "Search the vault in Obsidian",
            &["search obsidian for {query}", "find {query} in my vault"],
            &["query"],
        ),
        option(
            "safari.new_tab",
            "Open a new tab in Safari",
            &["new tab", "open a tab"],
            &[],
        ),
    ];
    let t0 = Instant::now();
    let result = provider.pick_routine(&request, &options, &CancelToken::new());
    let took = t0.elapsed();
    match result {
        Ok(p) => {
            match &p.routine {
                Some(id) => println!("routine {id}, slots {:?}", p.slots),
                None => println!("routine none"),
            }
            if let Some(why) = &p.rejected {
                println!("the model's answer was rejected: {why:?}");
            }
            println!(
                "tokens in {}, out {}; estimated ${:.6}; {took:?} (measured here, {})",
                p.usage.tokens_in,
                p.usage.tokens_out,
                p.usage.cost_usd.unwrap_or(0.0),
                provider.config().model
            );
        }
        Err(e) => println!("pick failed: {e} ({took:?})"),
    }
    if let Ok(r) = provider.guard().report() {
        println!(
            "spend guard: today ${:.4} of ${:.2}, month ${:.4} of ${:.2}",
            r.today_usd, r.limits.per_day_usd, r.month_usd, r.limits.per_month_usd
        );
    }
}
