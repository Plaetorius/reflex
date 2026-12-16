//! The vocabulary (D35): terms, spoken forms, aliases, project terms.

use reflex_store::{
    project_terms, project_terms_in, InstalledApp, ProjectEnv, SqliteStore, Startup, UserFiles,
    HAND_WRITTEN_CONFIDENCE, SCHEMA_VERSION,
};
use reflex_types::{
    Alias, AliasOrigin, Entity, ResolvedBy, SlotType, Store, StoreError, Term, TermSource,
};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};

/// The project's terms with no home and no environment, so the tests never
/// depend on the machine's own registry configuration.
fn terms_of(dir: &Path) -> Result<Vec<Term>, String> {
    project_terms_in(dir, &ProjectEnv::default())
}

fn app(name: &str, bundle: &str) -> InstalledApp {
    InstalledApp {
        name: name.into(),
        bundle_id: bundle.into(),
        path: PathBuf::from(format!("{name}.app")),
    }
}

fn learned(heard: &str) -> Alias {
    Alias {
        heard: heard.into(),
        confidence: 0.6,
        learned_from: AliasOrigin::UserCorrection,
    }
}

fn term<'a>(vocab: &'a [Term], canonical: &str) -> Option<&'a Term> {
    vocab.iter().find(|t| t.canonical == canonical)
}

/// A generator that records every call.
struct Gen(RefCell<Vec<String>>);

impl Gen {
    fn new() -> Self {
        Gen(RefCell::new(Vec::new()))
    }
    fn forms(&self, s: &str) -> Vec<String> {
        self.0.borrow_mut().push(s.to_owned());
        vec![s.to_lowercase(), format!("{} app", s.to_lowercase())]
    }
}

fn startup(dir: &Path, apps: Vec<InstalledApp>) -> Startup {
    Startup {
        user: Some(UserFiles::in_dir(dir)),
        installed_apps: apps,
        verbose: false,
    }
}

#[test]
fn migration_adds_the_vocabulary_tables() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.sqlite");
    drop(SqliteStore::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "DROP TABLE terms; DROP TABLE term_aliases; DROP TABLE vocab_version;
         DROP TABLE menu_routines; DROP TABLE menu_scans;
         DROP TABLE learned_phrases;
         DROP TABLE app_versions; DROP TABLE route_verifications;
         DROP TABLE mined_routines;
         UPDATE schema_version SET version = 4;",
    )
    .unwrap();
    drop(conn);
    let store = SqliteStore::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(store.vocabulary_version().unwrap(), 0);
    assert!(store
        .add_term(&Term::new("Reflex", TermSource::User))
        .unwrap());
    assert_eq!(store.vocabulary().unwrap().len(), 1);
}

#[test]
fn on_screen_terms_are_refused() {
    let store = SqliteStore::open_in_memory().unwrap();
    let err = store
        .add_term(&Term::new("Quarterly", TermSource::OnScreen))
        .unwrap_err();
    assert!(matches!(err, StoreError::Invalid(_)), "{err:?}");
    let err = store
        .set_project_terms(
            Path::new("."),
            &[Term::new("Quarterly", TermSource::OnScreen)],
            &|_| Vec::new(),
        )
        .unwrap_err();
    assert!(matches!(err, StoreError::Invalid(_)));
    assert!(store.vocabulary().unwrap().is_empty());
}

#[test]
fn start_up_adds_app_and_entity_terms_and_generates_forms_once() {
    let dir = tempfile::tempdir().unwrap();
    let files = UserFiles::in_dir(dir.path());
    fs::create_dir_all(&files.routes_dir).unwrap();
    fs::write(
        &files.entities_file,
        "- { name: Jack Smith, aliases: [jacky], app: slack, kind: contact, id: { user_id: U1 } }\n",
    )
    .unwrap();
    let st = startup(
        dir.path(),
        vec![
            app("Obsidian", "md.obsidian"),
            app("Notes", "com.apple.Notes"),
        ],
    );
    let store = SqliteStore::open_in_memory().unwrap();
    store
        .put_entity(&Entity {
            name: "design".into(),
            app: "slack".into(),
            kind: SlotType::Channel,
            ids: Default::default(),
            resolved_by: ResolvedBy::Api,
            last_used: None,
        })
        .unwrap();
    let g = Gen::new();
    store
        .load_at_start_with_vocabulary(&st, &|s| g.forms(s))
        .unwrap();
    let mut called = g.0.borrow().clone();
    called.sort();
    assert_eq!(called, ["Jack Smith", "Notes", "Obsidian", "design"]);

    let vocab = store.vocabulary().unwrap();
    let obsidian = term(&vocab, "Obsidian").unwrap();
    assert_eq!(obsidian.source, TermSource::InstalledApp);
    assert_eq!(obsidian.spoken_forms, ["obsidian", "obsidian app"]);
    let jack = term(&vocab, "Jack Smith").unwrap();
    assert_eq!(jack.source, TermSource::Entity);
    assert_eq!(jack.aliases.len(), 1);
    assert_eq!(jack.aliases[0].heard, "jacky");
    assert_eq!(jack.aliases[0].learned_from, AliasOrigin::HandWritten);
    assert!(term(&vocab, "jacky").is_none(), "an alias is not a term");
    assert_eq!(term(&vocab, "design").unwrap().source, TermSource::Entity);

    // A reload neither regenerates nor changes anything.
    let version = store.vocabulary_version().unwrap();
    g.0.borrow_mut().clear();
    store.reload_with_vocabulary(&st, &|s| g.forms(s)).unwrap();
    assert!(g.0.borrow().is_empty());
    assert_eq!(store.vocabulary_version().unwrap(), version);

    // An undo never lowers a hand-written alias.
    let kept = store
        .set_alias_confidence("Jack Smith", "jacky", 0.1)
        .unwrap();
    assert_eq!(kept, HAND_WRITTEN_CONFIDENCE);
}

#[test]
fn a_gone_term_is_removed_unless_learned_or_used_then_kept_stale() {
    let dir = tempfile::tempdir().unwrap();
    let apps = vec![
        app("Alpha", "dev.example.alpha"),
        app("Beta", "dev.example.beta"),
        app("Gamma", "dev.example.gamma"),
    ];
    let store = SqliteStore::open_in_memory().unwrap();
    let none = |_: &str| Vec::new();
    store
        .load_at_start_with_vocabulary(&startup(dir.path(), apps), &none)
        .unwrap();
    assert_eq!(store.add_alias("Beta", &learned("better")).unwrap(), None);
    store.touch_term("Gamma", 1_000).unwrap();

    let v0 = store.vocabulary_version().unwrap();
    store
        .reload_with_vocabulary(&startup(dir.path(), Vec::new()), &none)
        .unwrap();
    assert!(store.vocabulary_version().unwrap() > v0);
    let vocab = store.vocabulary().unwrap();
    assert!(term(&vocab, "Alpha").is_none());
    assert_eq!(term(&vocab, "Beta").unwrap().aliases[0].heard, "better");
    assert_eq!(term(&vocab, "Gamma").unwrap().last_used, Some(1_000));

    store.forget_vocabulary().unwrap();
    let vocab = store.vocabulary().unwrap();
    assert!(vocab.is_empty(), "{vocab:?}");
}

#[test]
fn forget_clears_learned_aliases_and_use_and_keeps_generated_terms() {
    let store = SqliteStore::open_in_memory().unwrap();
    let mut t = Term::new("Reflex", TermSource::User);
    t.spoken_forms = vec!["reflex".into()];
    store.add_term(&t).unwrap();
    store.add_alias("Reflex", &learned("reflects")).unwrap();
    store
        .add_alias(
            "Reflex",
            &Alias {
                heard: "re flex".into(),
                confidence: 0.2,
                learned_from: AliasOrigin::HandWritten,
            },
        )
        .unwrap();
    store.touch_term("Reflex", 5).unwrap();
    store.forget_vocabulary().unwrap();
    let vocab = store.vocabulary().unwrap();
    let r = term(&vocab, "Reflex").unwrap();
    assert_eq!(r.last_used, None);
    assert_eq!(r.spoken_forms, ["reflex"]);
    assert_eq!(r.aliases.len(), 1);
    assert_eq!(r.aliases[0].heard, "re flex");
    assert_eq!(r.aliases[0].confidence, HAND_WRITTEN_CONFIDENCE);
}

#[test]
fn an_alias_means_one_canonical_and_the_owner_is_returned() {
    let store = SqliteStore::open_in_memory().unwrap();
    store
        .add_term(&Term::new("Slack", TermSource::User))
        .unwrap();
    store
        .add_term(&Term::new("Slick", TermSource::User))
        .unwrap();
    assert_eq!(store.add_alias("Slack", &learned("Slag")).unwrap(), None);
    assert_eq!(
        store.add_alias("Slick", &learned("slag")).unwrap(),
        Some("Slack".to_owned())
    );
    assert!(matches!(
        store.add_alias("Nope", &learned("x")).unwrap_err(),
        StoreError::NotFound(_)
    ));
    assert_eq!(
        store.set_alias_confidence("Slack", "slag", 0.3).unwrap(),
        0.3
    );
    assert!(store.set_alias_confidence("Slick", "slag", 0.3).is_err());
    assert!(store.remove_alias("SLAG").unwrap());
    assert_eq!(store.add_alias("Slick", &learned("slag")).unwrap(), None);
}

#[test]
fn the_same_canonical_from_two_sources_merges_into_one_term() {
    let store = SqliteStore::open_in_memory().unwrap();
    let mut a = Term::new("Notes", TermSource::InstalledApp);
    a.spoken_forms = vec!["notes".into()];
    let mut b = Term::new("Notes", TermSource::Entity);
    b.spoken_forms = vec!["the notes".into(), "notes".into()];
    store.add_term(&a).unwrap();
    store.add_term(&b).unwrap();
    assert!(
        !store.add_term(&a).unwrap(),
        "an existing row is not replaced"
    );
    let vocab = store.vocabulary().unwrap();
    assert_eq!(vocab.len(), 1);
    assert_eq!(vocab[0].source, TermSource::Entity);
    assert_eq!(vocab[0].spoken_forms, ["the notes", "notes"]);
}

#[test]
fn extra_forms_are_added_once_by_a_background_job() {
    let store = SqliteStore::open_in_memory().unwrap();
    store
        .add_term(&Term::new("Obsidian", TermSource::InstalledApp))
        .unwrap();
    store
        .add_term(&Term::new("Jack", TermSource::Entity))
        .unwrap();
    let todo = store
        .terms_without_extra_forms(Some(TermSource::InstalledApp))
        .unwrap();
    assert_eq!(todo.len(), 1);
    assert_eq!(todo[0].canonical, "Obsidian");
    store
        .add_spoken_forms("Obsidian", &["ob sidian".into(), "Obsidian".into()])
        .unwrap();
    assert!(store
        .terms_without_extra_forms(Some(TermSource::InstalledApp))
        .unwrap()
        .is_empty());
    // The entity is a person's name: never offered.
    assert!(store.terms_without_extra_forms(None).unwrap().is_empty());
    let vocab = store.vocabulary().unwrap();
    assert_eq!(
        term(&vocab, "Obsidian").unwrap().spoken_forms,
        ["ob sidian", "obsidian"]
    );
    assert!(store.add_spoken_forms("Nope", &[]).is_err());
}

fn fake_project(root: &Path) -> PathBuf {
    let dir = root.join("my-project");
    fs::create_dir_all(dir.join(".git")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"my-project\"\n\n[dependencies]\nserde = { version = \"1\" }\ntokio.workspace = true\n\n[dev-dependencies]\ntempfile = \"3\" # tests\nlocalcrate = { path = \"../localcrate\" }\nforkedcrate = { git = \"https://example.com/forkedcrate\" }\nsharedcrate.workspace = true\n\n[dependencies.rusqlite]\nversion = \"0.39\"\n\n[workspace]\nmembers = [\n  \"crates/innercrate\",\n]\n\n[workspace.dependencies]\ntokio = \"1\"\nsharedcrate = { path = \"crates/sharedcrate\" }\n",
    )
    .unwrap();
    fs::write(
        dir.join("package.json"),
        r#"{"name":"x","dependencies":{"next":"14","@types/node":"20","mylib":"file:../mylib"},"devDependencies":{"vitest":"1","otherlib":"workspace:*"}}"#,
    )
    .unwrap();
    fs::write(
        dir.join("pyproject.toml"),
        "[project]\nname = \"x\"\ndependencies = [\n  \"requests>=2\",\n  \"numpy\",\n  \"mypkg @ git+https://example.com/mypkg\",\n]\n\n[tool.poetry.dependencies]\npython = \"^3.11\"\npandas = \"*\"\n",
    )
    .unwrap();
    fs::write(dir.join("requirements.txt"), "# pinned\nflask==3.0\n").unwrap();
    fs::write(
        dir.join("go.mod"),
        "module example.com/x\n\nrequire github.com/spf13/cobra v1.8.0\nrequire (\n\tgithub.com/example/thing/v2 v2.0.0 // indirect\n\texample.com/internal/gotool v0.1.0\n)\nreplace example.com/internal/gotool => ../gotool\n",
    )
    .unwrap();
    fs::write(
        dir.join("Package.swift"),
        "dependencies: [\n  .package(url: \"https://github.com/apple/swift-argument-parser.git\", from: \"1.0.0\"),\n  .package(path: \"../swiftlocal\"),\n]\n",
    )
    .unwrap();
    fs::write(
        dir.join(".git").join("config"),
        "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = git@github.com:someone/glider-repo.git\n",
    )
    .unwrap();
    dir
}

#[test]
fn project_terms_reads_only_names_and_keeps_private_ones_private() {
    let root = tempfile::tempdir().unwrap();
    let dir = fake_project(root.path());
    let terms = terms_of(&dir).unwrap();
    let source = |name: &str| {
        terms
            .iter()
            .find(|t| t.canonical == name)
            .unwrap_or_else(|| panic!("{name} missing from {terms:?}"))
            .source
    };
    for public in [
        "serde", "tokio", "tempfile", "rusqlite", "next", "vitest", "requests", "numpy", "pandas",
        "flask",
    ] {
        assert_eq!(source(public), TermSource::Project, "{public}");
    }
    for private in [
        "my-project",  // directory and package name
        "glider-repo", // git remote
        "localcrate",  // path dependency
        "forkedcrate", // git dependency
        "sharedcrate", // workspace dependency with a path
        "innercrate",  // workspace member
        "@types/node", // scoped npm package
        "mylib",       // file: specifier
        "otherlib",    // workspace: specifier
        "mypkg",       // direct URL requirement
        "gotool",      // replaced by a local path
        "swiftlocal",  // path package
        "cobra",       // Go module on a general host: private by default
        "thing",
        "swift-argument-parser", // Swift url: package: always private
    ] {
        assert_eq!(source(private), TermSource::ProjectName, "{private}");
    }
    let names: Vec<&str> = terms.iter().map(|t| t.canonical.as_str()).collect();
    assert_eq!(
        source("x"),
        TermSource::ProjectName,
        "a manifest's own package name"
    );
    for never in ["python", "version", "name", "members"] {
        assert!(!names.contains(&never), "{never} in {names:?}");
    }
}

#[test]
fn a_private_registry_makes_every_dependency_private() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("reg");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("requirements.txt"),
        "--extra-index-url https://example.com/simple\nflask\n",
    )
    .unwrap();
    fs::write(
        dir.join("package.json"),
        r#"{"dependencies":{"left-pad":"1"},"publishConfig":{"registry":"https://example.com"}}"#,
    )
    .unwrap();
    let terms = terms_of(&dir).unwrap();
    assert!(
        terms.iter().all(|t| t.source == TermSource::ProjectName),
        "{terms:?}"
    );
}

/// One small project: its name, its files, then the names that must be
/// private and those that must be public.
type Case = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static [&'static str],
    &'static [&'static str],
);

/// One small project per case.
#[test]
fn unrecognised_sources_stay_private() {
    #[rustfmt::skip]
    let cases: &[Case] = &[
        // The four cases of the security review.
        ("go-private-host", &[("go.mod",
            "module example.com/me/app\nrequire (\n\tgit.internal.example/team/tool v1.0.0\n\tgithub.com/someone/lib v1.0.0\n\tgolang.org/x/text v0.14.0\n)\n")],
            &["tool", "lib", "app"], &["text"]),
        ("swift-private-url", &[("Package.swift",
            "let package = Package(name: \"App\",\n  dependencies: [\n    .package(url: \"https://git.internal.example/team/corpkit.git\", from: \"1.0.0\"),\n  ])\n")],
            &["corpkit", "App"], &[]),
        ("uv-index", &[("pyproject.toml",
            "[project]\nname = \"app\"\ndependencies = [\"numpy\", \"corp-lib\"]\n\n[[tool.uv.index]]\nname = \"corp\"\nurl = \"https://pypi.internal.example/simple\"\n")],
            &["numpy", "corp-lib"], &[]),
        ("uv-sources", &[("pyproject.toml",
            "[project]\ndependencies = [\"numpy\", \"corp-lib\"]\n\n[tool.uv.sources.corp-lib]\nindex = \"corp\"\n")],
            &["numpy", "corp-lib"], &[]),
        // Side files that redirect a registry.
        ("cargo-config", &[("Cargo.toml", "[dependencies]\nserde = \"1\"\n"),
            (".cargo/config.toml", "[registries.corp]\nindex = \"sparse+https://crates.internal.example/\"\n")],
            &["serde"], &[]),
        ("npmrc", &[("package.json", r#"{"dependencies":{"left-pad":"1"}}"#),
            (".npmrc", "registry=https://npm.internal.example/\n")],
            &["left-pad"], &[]),
        ("npm-workspaces", &[("package.json", r#"{"workspaces":["pkgs/*"],"dependencies":{"inner":"^1"}}"#)],
            &["inner"], &[]),
        ("requirements-include", &[("requirements.txt", "-r other.txt\nflask\n")],
            &["flask"], &[]),
        // A line the scanner cannot read makes the manifest's names private.
        ("cargo-unreadable", &[("Cargo.toml", "[dependencies]\nserde = \"1\"\nthis is not toml\n")],
            &["serde"], &[]),
        // The clean forms stay public.
        ("cargo-clean", &[("Cargo.toml", "[dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\n")],
            &[], &["serde"]),
        ("npm-clean", &[("package.json", r#"{"dependencies":{"left-pad":"^1.3.0"}}"#)],
            &[], &["left-pad"]),
        ("python-clean", &[("requirements.txt", "numpy>=1.26\n")], &[], &["numpy"]),
    ];
    let root = tempfile::tempdir().unwrap();
    for (name, files, private, public) in cases {
        let dir = root.path().join(name);
        for (rel, text) in *files {
            let path = dir.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let terms = terms_of(&dir).unwrap();
        let source = |n: &str| {
            terms
                .iter()
                .find(|t| t.canonical == n)
                .unwrap_or_else(|| panic!("{name}: {n} missing from {terms:?}"))
                .source
        };
        for n in *private {
            assert_eq!(source(n), TermSource::ProjectName, "{name}: {n}");
        }
        for n in *public {
            assert_eq!(source(n), TermSource::Project, "{name}: {n}");
        }
    }
}

#[test]
fn private_names_are_never_offered_for_cloud_spoken_forms() {
    let root = tempfile::tempdir().unwrap();
    let dir = fake_project(root.path());
    let store = SqliteStore::open_in_memory().unwrap();
    store
        .set_project_terms(&dir, &terms_of(&dir).unwrap(), &|_| Vec::new())
        .unwrap();
    // A name that is both an entity and an installed app, and both the
    // user's and a dependency.
    store
        .add_term(&Term::new("Notes", TermSource::Entity))
        .unwrap();
    store
        .add_term(&Term::new("Notes", TermSource::InstalledApp))
        .unwrap();
    store
        .add_term(&Term::new("serde", TermSource::User))
        .unwrap();
    store
        .add_term(&Term::new("Obsidian", TermSource::InstalledApp))
        .unwrap();

    let offered: Vec<Term> = store.terms_without_extra_forms(None).unwrap();
    let names: Vec<&str> = offered.iter().map(|t| t.canonical.as_str()).collect();
    assert_eq!(
        names,
        ["Obsidian"],
        "only installed app names may leave (D37)"
    );
    for never in [
        "tokio", // a public dependency: still never sent (D37)
        "Notes",
        "serde",
        "my-project",
        "glider-repo",
        "localcrate",
        "@types/node",
    ] {
        assert!(!names.contains(&never), "{never} offered: {names:?}");
    }
    assert!(offered
        .iter()
        .all(|t| t.source.may_leave_the_machine_for_spoken_forms()));
    let apps = store
        .terms_without_extra_forms(Some(TermSource::InstalledApp))
        .unwrap();
    assert_eq!(apps.len(), 1);
    // The merged source of a shared name is the private one.
    let vocab = store.vocabulary().unwrap();
    assert_eq!(term(&vocab, "Notes").unwrap().source, TermSource::Entity);
    assert_eq!(term(&vocab, "serde").unwrap().source, TermSource::User);
    assert_eq!(
        term(&vocab, "my-project").unwrap().source,
        TermSource::ProjectName
    );
}

#[test]
fn migration_six_reads_old_project_rows_as_private() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.sqlite");
    drop(SqliteStore::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO terms (canonical, source) VALUES ('my-project', 'project');
         DROP TABLE menu_routines; DROP TABLE menu_scans;
         DROP TABLE learned_phrases;
         DROP TABLE app_versions; DROP TABLE route_verifications;
         DROP TABLE mined_routines;
         UPDATE schema_version SET version = 5;",
    )
    .unwrap();
    drop(conn);
    let store = SqliteStore::open(&path).unwrap();
    let vocab = store.vocabulary().unwrap();
    assert_eq!(
        term(&vocab, "my-project").unwrap().source,
        TermSource::ProjectName
    );
    assert!(store.terms_without_extra_forms(None).unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn project_terms_never_follows_a_symbolic_link_out() {
    let root = tempfile::tempdir().unwrap();
    let outside = root.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(
        outside.join("Cargo.toml"),
        "[dependencies]\nsecretdep = \"1\"\n",
    )
    .unwrap();
    let dir = root.path().join("proj");
    fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(outside.join("Cargo.toml"), dir.join("Cargo.toml")).unwrap();
    let names: Vec<String> = terms_of(&dir)
        .unwrap()
        .into_iter()
        .map(|t| t.canonical)
        .collect();
    assert_eq!(names, ["proj"]);
    let link = root.path().join("link");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    assert!(terms_of(&link).is_err());
}

#[test]
fn project_terms_refuses_root_and_home() {
    assert!(project_terms(Path::new("/")).is_err());
    if let Some(home) = std::env::var_os("HOME") {
        assert!(project_terms(Path::new(&home)).is_err());
    }
}

#[test]
fn project_terms_are_kept_per_project_under_a_hash() {
    let root = tempfile::tempdir().unwrap();
    let a = fake_project(root.path());
    let b = root.path().join("other");
    fs::create_dir_all(&b).unwrap();
    fs::write(b.join("requirements.txt"), "flask\nnumpy\n").unwrap();
    let store = SqliteStore::open_in_memory().unwrap();
    let none = |_: &str| Vec::new();
    store
        .set_project_terms(&a, &terms_of(&a).unwrap(), &none)
        .unwrap();
    store
        .set_project_terms(&b, &terms_of(&b).unwrap(), &none)
        .unwrap();
    // Project b drops numpy; project a still has it.
    fs::write(b.join("requirements.txt"), "flask\n").unwrap();
    store
        .set_project_terms(&b, &terms_of(&b).unwrap(), &none)
        .unwrap();
    let vocab = store.vocabulary().unwrap();
    assert!(term(&vocab, "numpy").is_some());
    assert!(term(&vocab, "other").is_some());
    // Project a is emptied: numpy is gone everywhere, flask stays for b.
    store.set_project_terms(&a, &[], &none).unwrap();
    let vocab = store.vocabulary().unwrap();
    assert!(term(&vocab, "numpy").is_none());
    assert!(term(&vocab, "flask").is_some());

    // No path is stored, only hashes.
    let db = root.path().join("db.sqlite");
    let file_store = SqliteStore::open(&db).unwrap();
    file_store
        .set_project_terms(&a, &terms_of(&a).unwrap(), &none)
        .unwrap();
    drop(file_store);
    let conn = rusqlite::Connection::open(&db).unwrap();
    let projects: Vec<String> = conn
        .prepare("SELECT projects FROM terms")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let root_text = root.path().to_string_lossy().into_owned();
    assert!(projects
        .iter()
        .all(|p| !p.contains(&root_text) && !p.contains('/')));
}

/// Where a redirect file of a case goes.
#[derive(Clone, Copy)]
enum At {
    /// The project directory.
    Project,
    /// The repository root, two levels above the project.
    Repo,
    /// Above the repository root: never read.
    AboveRepo,
    /// The user's home.
    Home,
}

/// A label, files to place, environment variables, a Cargo.toml to use
/// instead of the clean one, and the probe names that must be private.
type RedirectCase = (
    &'static str,
    &'static [(At, &'static str, &'static str)],
    &'static [(&'static str, &'static str)],
    Option<&'static str>,
    &'static [&'static str],
);

/// Every way a registry may be redirected makes that ecosystem private,
/// and only that one. The probes: `serde` (Cargo), `left-pad` (npm),
/// `numpy` (Python), `text` (Go).
#[test]
fn any_registry_redirect_makes_its_ecosystem_private() {
    use At::*;
    #[rustfmt::skip]
    let cases: &[RedirectCase] = &[
        ("clean", &[], &[], None, &[]),
        // Project level.
        ("p-npmrc", &[(Project, ".npmrc", "registry=https://npm.internal.example/\n")], &[], None, &["left-pad"]),
        ("p-yarnrc-yml", &[(Project, ".yarnrc.yml", "npmRegistryServer: https://npm.internal.example\n")], &[], None, &["left-pad"]),
        ("p-yarnrc", &[(Project, ".yarnrc", "registry \"https://npm.internal.example\"\n")], &[], None, &["left-pad"]),
        ("p-bunfig", &[(Project, "bunfig.toml", "[install]\nregistry = \"https://npm.internal.example\"\n")], &[], None, &["left-pad"]),
        ("p-cargo", &[(Project, ".cargo/config.toml", "[source.crates-io]\nreplace-with = \"corp\"\n")], &[], None, &["serde"]),
        ("p-pip", &[(Project, "pip.conf", "[global]\n")], &[], None, &["numpy"]),
        ("p-go-env", &[(Project, "go.env", "GOFLAGS=-mod=mod\n")], &[], None, &["text"]),
        // Ancestor level, up to the repository root.
        ("r-npmrc", &[(Repo, ".npmrc", "@corp:registry=https://npm.internal.example/\n")], &[], None, &["left-pad"]),
        ("r-yarnrc-yml", &[(Repo, ".yarnrc.yml", "npmScopes:\n  corp:\n    npmRegistryServer: https://x\n")], &[], None, &["left-pad"]),
        ("r-yarnrc", &[(Repo, ".yarnrc", "registry \"https://npm.internal.example\"\n")], &[], None, &["left-pad"]),
        ("r-bunfig", &[(Repo, "bunfig.toml", "[install.scopes]\ncorp = \"https://x\"\n")], &[], None, &["left-pad"]),
        ("r-cargo", &[(Repo, ".cargo/config", "[registries.corp]\nindex = \"https://x\"\n")], &[], None, &["serde"]),
        ("r-uv", &[(Repo, "uv.toml", "")], &[], None, &["numpy"]),
        ("r-go-env", &[(Repo, "go.env", "")], &[], None, &["text"]),
        // Above the repository root nothing is read.
        ("above-repo", &[(AboveRepo, ".npmrc", "registry=https://npm.internal.example/\n")], &[], None, &[]),
        // User level.
        ("u-npmrc", &[(Home, ".npmrc", "registry=https://npm.internal.example/\n")], &[], None, &["left-pad"]),
        ("u-npmrc-harmless", &[(Home, ".npmrc", "fund=false\n")], &[], None, &[]),
        ("u-yarnrc-yml", &[(Home, ".yarnrc.yml", "npmRegistryServer: https://x\n")], &[], None, &["left-pad"]),
        ("u-bunfig", &[(Home, ".bunfig.toml", "[install]\nregistry = \"https://x\"\n")], &[], None, &["left-pad"]),
        ("u-cargo", &[(Home, ".cargo/config.toml", "[registries.corp]\nindex = \"https://x\"\n")], &[], None, &["serde"]),
        ("u-pip-xdg", &[(Home, ".config/pip/pip.conf", "[global]\nindex-url = https://x\n")], &[], None, &["numpy"]),
        ("u-pip-mac", &[(Home, "Library/Application Support/pip/pip.conf", "[global]\nextra-index-url = https://x\n")], &[], None, &["numpy"]),
        ("u-uv", &[(Home, ".config/uv/uv.toml", "[[index]]\nurl = \"https://x\"\n")], &[], None, &["numpy"]),
        ("u-go-env", &[(Home, ".config/go/env", "GOPRIVATE=git.internal.example\n")], &[], None, &["text"]),
        // Environment.
        ("e-cargo", &[], &[("CARGO_REGISTRIES_CORP_INDEX", "https://x")], None, &["serde"]),
        ("e-npm", &[], &[("npm_config_registry", "https://x")], None, &["left-pad"]),
        ("e-pip", &[], &[("PIP_INDEX_URL", "https://x")], None, &["numpy"]),
        ("e-uv", &[], &[("UV_INDEX_URL", "https://x")], None, &["numpy"]),
        ("e-goprivate", &[], &[("GOPRIVATE", "git.internal.example")], None, &["text"]),
        ("e-goproxy", &[], &[("GOPROXY", "https://proxy.internal.example")], None, &["text"]),
        ("e-empty", &[], &[("GOPROXY", "")], None, &[]),
        // Patch, replace, rename in the manifest.
        ("patch-table", &[], &[], Some("[dependencies]\nserde = \"1\"\n\n[patch.crates-io.mycrate]\npath = \"../mycrate\"\n"), &["serde"]),
        ("patch-entry", &[], &[], Some("[dependencies]\nserde = \"1\"\n\n[patch.crates-io]\nmycrate = { path = \"../mycrate\" }\n"), &["serde"]),
        ("replace", &[], &[], Some("[dependencies]\nserde = \"1\"\n\n[replace]\n\"foo:0.1.0\" = { path = \"../foo\" }\n"), &["serde"]),
        ("rename", &[], &[], Some("[dependencies]\nserde = { version = \"1\", package = \"serde_json\" }\n"), &["serde"]),
    ];
    let probes = ["serde", "left-pad", "numpy", "text"];
    let root = tempfile::tempdir().unwrap();
    for (label, files, vars, cargo, private) in cases {
        let base = root.path().join(label);
        let repo = base.join("repo");
        let project = repo.join("a").join("project");
        let home = base.join("home");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&home).unwrap();
        let cargo_toml = cargo.unwrap_or("[dependencies]\nserde = \"1\"\n");
        fs::write(project.join("Cargo.toml"), cargo_toml).unwrap();
        fs::write(
            project.join("package.json"),
            r#"{"dependencies":{"left-pad":"^1.3.0"}}"#,
        )
        .unwrap();
        fs::write(project.join("requirements.txt"), "numpy>=1.26\n").unwrap();
        fs::write(
            project.join("go.mod"),
            "module example.com/p\nrequire golang.org/x/text v0.14.0\n",
        )
        .unwrap();
        for (at, rel, text) in *files {
            let dir = match at {
                Project => &project,
                Repo => &repo,
                AboveRepo => &base,
                Home => &home,
            };
            let path = dir.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let env = ProjectEnv {
            home: Some(home.clone()),
            vars: vars
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        };
        let terms = project_terms_in(&project, &env).unwrap();
        for probe in probes {
            let got = terms
                .iter()
                .find(|t| t.canonical == probe)
                .unwrap_or_else(|| panic!("{label}: {probe} missing"))
                .source;
            let want = if private.contains(&probe) {
                TermSource::ProjectName
            } else {
                TermSource::Project
            };
            assert_eq!(got, want, "{label}: {probe}");
        }
    }
}

#[cfg(unix)]
#[test]
fn an_unreadable_redirect_file_makes_its_ecosystem_private() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("p");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join("package.json"),
        r#"{"dependencies":{"left-pad":"^1.3.0"}}"#,
    )
    .unwrap();
    fs::write(root.path().join("elsewhere"), "fund=false\n").unwrap();
    std::os::unix::fs::symlink(root.path().join("elsewhere"), project.join(".npmrc")).unwrap();
    let terms = terms_of(&project).unwrap();
    let pad = terms.iter().find(|t| t.canonical == "left-pad").unwrap();
    assert_eq!(pad.source, TermSource::ProjectName);
}
