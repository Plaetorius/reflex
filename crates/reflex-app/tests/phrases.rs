//! `reflex phrases list | forget | export` on the fixture store. Nothing is
//! sent; the file is written only where `--out` says.

use reflex_app::cli::phrases_command;
use reflex_app::setup::FixtureLoader;
use reflex_app::StoreLoader;
use reflex_types::{LearnedPhrase, PhraseOrigin, RoutineId};

const SHAREABLE: &str = "turn mute on in the fixture app";
const PRIVATE: &str = "mute fixture for zorblaxname";

fn loader() -> FixtureLoader {
    let l = FixtureLoader::new().unwrap();
    l.load().unwrap();
    for phrase in [SHAREABLE, PRIVATE] {
        let r = l
            .learn_phrase(&LearnedPhrase {
                phrase: phrase.into(),
                routine: RoutineId::from("fixture.mute"),
                origin: PhraseOrigin::ModelChoice,
                template: true,
                successes: 2,
                failures: 0,
                last_used_unix_ms: 0,
            })
            .unwrap();
        assert_eq!(r, reflex_store::Learned::Added, "{phrase}");
    }
    l
}

fn run(l: &FixtureLoader, args: &[&str], out: Option<&std::path::Path>) -> Result<String, String> {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let mut w = Vec::new();
    phrases_command(l, &args, out, vec!["zorblaxname".into()], &mut w)?;
    Ok(String::from_utf8(w).unwrap())
}

#[test]
fn export_writes_nothing_without_out_and_only_kept_phrases_with_it() {
    let l = loader();
    let dir = tempfile::tempdir().unwrap();
    let shown = run(&l, &["export"], None).unwrap();
    assert!(shown.contains(SHAREABLE), "{shown}");
    assert!(
        shown.contains(PRIVATE) && shown.contains("private_term"),
        "{shown}"
    );
    assert!(shown.contains("Nothing written"), "{shown}");
    assert!(
        shown.contains("Read the file before committing it"),
        "{shown}"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

    let file = dir.path().join("phrases.yaml");
    let shown = run(&l, &["export"], Some(&file)).unwrap();
    assert!(
        shown.contains("Read the file before committing it"),
        "{shown}"
    );
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(written.contains(SHAREABLE), "{written}");
    assert!(!written.contains("zorblaxname"), "{written}");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn list_and_forget() {
    let l = loader();
    let shown = run(&l, &["list"], None).unwrap();
    assert!(
        shown.contains(SHAREABLE) && shown.contains("fixture.mute"),
        "{shown}"
    );
    assert!(
        shown.contains("successes 2, failures 0, model choice"),
        "{shown}"
    );
    assert!(shown.contains("2 learned phrases"), "{shown}");
    let forget: Vec<&str> = std::iter::once("forget")
        .chain(PRIVATE.split(' '))
        .collect();
    run(&l, &forget, None).unwrap();
    assert!(run(&l, &forget, None).is_err(), "already forgotten");
    assert!(run(&l, &["list"], None)
        .unwrap()
        .contains("1 learned phrases"));
}
