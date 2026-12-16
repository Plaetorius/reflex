//! The resolution log: what each request resolved into (its intents and
//! their slots) and how often its steps were retried (v2 section 12).
//!
//! `resolutions.jsonl` sits beside the request log, one
//! [`ResolutionRecord`] per line, joined to the request by `request_id`.
//! Slot names and types are always kept. Slot values are user text, so they
//! follow the request text: hashed mode and a log without text drop them
//! ([`ResolutionRecord::without_values`]). The report counts intents, slot
//! names and retries; it never prints a slot value.

use crate::error::Result;
use crate::store::{describe, Store};
use reflex_types::ResolutionRecord;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Routine key in the report for intents that resolved to no routine
/// (tier 3).
pub const NO_ROUTINE: &str = "(none)";

/// The resolution log as read: the last record per request id, in file order
/// of first appearance, and the lines that could not be read.
#[derive(Debug, Clone, Default)]
pub struct ResolutionLog {
    records: Vec<ResolutionRecord>,
    /// Lines that could not be read: (line number, reason without content).
    pub corrupt: Vec<(usize, String)>,
}

impl ResolutionLog {
    /// Reads the resolution log in `store`, under its shared lock. A missing
    /// file is an empty log.
    pub fn load(store: &Store) -> Result<Self> {
        let raw = store.read_locked()?;
        let mut log = ResolutionLog::default();
        let mut index: BTreeMap<String, usize> = BTreeMap::new();
        for (i, line) in raw.split(|b| *b == b'\n').enumerate() {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let parsed = std::str::from_utf8(line)
                .map_err(|_| "not valid UTF-8".to_owned())
                .and_then(|s| {
                    serde_json::from_str::<ResolutionRecord>(s).map_err(|e| describe(&e))
                });
            match parsed {
                Ok(r) => match index.get(&r.request_id) {
                    Some(&k) => log.records[k] = r,
                    None => {
                        index.insert(r.request_id.clone(), log.records.len());
                        log.records.push(r);
                    }
                },
                Err(reason) => log.corrupt.push((i + 1, reason)),
            }
        }
        Ok(log)
    }

    /// One record per request, in order.
    pub fn records(&self) -> &[ResolutionRecord] {
        &self.records
    }

    /// The record of one request.
    pub fn get(&self, request_id: &str) -> Option<&ResolutionRecord> {
        self.records.iter().find(|r| r.request_id == request_id)
    }
}

/// The intents and retries part of the report. Counts and names only: no
/// slot value.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct ResolutionsReport {
    /// Requests with a resolution record.
    pub requests: usize,
    /// Intents over all of them, skipped ones included.
    pub intents: usize,
    /// Intents that did not run: their goal already held, or they were
    /// redundant.
    pub skipped_intents: usize,
    /// Requests that resolved into more than one intent.
    pub multi_intent_requests: usize,
    /// `intents / requests`, two decimals; `None` without records.
    pub intents_per_request: Option<f64>,
    /// Intents per routine they resolved to; [`NO_ROUTINE`] for tier 3.
    pub per_routine: BTreeMap<String, usize>,
    /// How often each slot name was filled, over all intents.
    pub slot_names: BTreeMap<String, usize>,
    /// Retries over all requests: steps retried on fresh state after a
    /// failed check.
    pub retries: u64,
    /// Requests with at least one retry.
    pub requests_retried: usize,
    /// Unreadable lines of the resolution log.
    pub corrupt_lines: usize,
}

impl ResolutionsReport {
    /// Counts the resolution log.
    pub fn build(log: &ResolutionLog) -> Self {
        let mut r = ResolutionsReport {
            corrupt_lines: log.corrupt.len(),
            ..ResolutionsReport::default()
        };
        for rec in log.records() {
            r.requests += 1;
            r.intents += rec.intents.len();
            r.multi_intent_requests += usize::from(rec.intents.len() > 1);
            r.retries += u64::from(rec.retries);
            r.requests_retried += usize::from(rec.retries > 0);
            for intent in &rec.intents {
                r.skipped_intents += usize::from(intent.skipped);
                let routine = intent
                    .routine
                    .as_ref()
                    .map_or_else(|| NO_ROUTINE.to_owned(), |id| id.as_str().to_owned());
                *r.per_routine.entry(routine).or_insert(0) += 1;
                for slot in &intent.slots {
                    *r.slot_names.entry(slot.name.clone()).or_insert(0) += 1;
                }
            }
        }
        r.intents_per_request = (r.requests > 0)
            .then(|| (r.intents as f64 * 100.0 / r.requests as f64).round() / 100.0);
        r
    }

    /// Appends the text form of this part of the report.
    pub fn render(&self, s: &mut String) {
        let _ = writeln!(s);
        let _ = writeln!(s, "Intents and retries (resolutions.jsonl)");
        if self.requests == 0 {
            let _ = writeln!(s, "no resolution records yet");
            if self.corrupt_lines > 0 {
                let _ = writeln!(s, "unreadable lines     {}", self.corrupt_lines);
            }
            return;
        }
        let _ = writeln!(
            s,
            "requests           {}, intents {} ({} per request), skipped {}, multi-intent requests {}",
            self.requests,
            self.intents,
            self.intents_per_request
                .map_or("n/a".to_owned(), |p| format!("{p:.2}")),
            self.skipped_intents,
            self.multi_intent_requests
        );
        let _ = writeln!(
            s,
            "retries            {} over {} requests ({} requests retried)",
            self.retries, self.requests, self.requests_retried
        );
        let _ = writeln!(s, "intents per routine:");
        for (routine, n) in &self.per_routine {
            let _ = writeln!(s, "  {routine:<30} {n}");
        }
        if !self.slot_names.is_empty() {
            let _ = writeln!(s, "slots filled, by name (values never shown):");
            for (name, n) in &self.slot_names {
                let _ = writeln!(s, "  {name:<30} {n}");
            }
        }
        if self.corrupt_lines > 0 {
            let _ = writeln!(s, "unreadable lines   {}", self.corrupt_lines);
        }
    }
}
