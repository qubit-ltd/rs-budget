// =============================================================================
//    Copyright (c) 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Compiles, runs, and checks links in the bilingual project documentation.

#[cfg(not(miri))]
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

const DOCUMENTS: [&str; 6] = [
    "README.md",
    "README.zh_CN.md",
    "doc/user_guide.md",
    "doc/user_guide.zh_CN.md",
    "doc/design.md",
    "doc/design.zh_CN.md",
];

#[cfg(not(miri))]
#[derive(Clone)]
struct Snippet {
    document: String,
    index: usize,
    features: Vec<String>,
    source: String,
}

#[cfg(not(miri))]
fn document_snippets(document: &str, name: &str) -> Vec<(usize, String)> {
    let mut snippets = Vec::new();
    let mut current: Option<(usize, String, String)> = None;
    let mut next_index = 0;

    for (line_index, line) in document.lines().enumerate() {
        let trimmed = line.trim();
        if let Some((index, fence, source)) = &mut current {
            if trimmed == fence {
                assert!(
                    source.contains("fn main("),
                    "{name}: Rust block {index} must contain its own main function"
                );
                assert!(
                    !source
                        .lines()
                        .any(|source_line| source_line.trim_start().starts_with("# ")),
                    "{name}: Rust block {index} must not use hidden Rustdoc lines"
                );
                snippets.push((*index, source.clone()));
                current = None;
            } else {
                source.push_str(line);
                source.push('\n');
            }
            continue;
        }

        if let Some(info) = trimmed.strip_prefix("```") {
            let info = info.trim();
            if info == "rust" {
                current = Some((next_index, "```".to_owned(), String::new()));
                next_index += 1;
            } else if info.starts_with("rust") {
                panic!("{name}: unsupported Rust fence mode at line {}: {info}", line_index + 1);
            }
        }
    }

    assert!(current.is_none(), "{name}: unterminated Rust code fence");
    snippets
}

#[cfg(not(miri))]
fn parse_manifest(root: &Path) -> Vec<Snippet> {
    let manifest = fs::read_to_string(root.join("tests/fixtures/documentation-snippets.tsv"))
        .expect("read documentation snippet manifest");
    let mut seen = BTreeSet::new();
    let mut snippets = Vec::new();

    for (line_index, line) in manifest.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields = line.split('\t').collect::<Vec<_>>();
        assert_eq!(fields.len(), 4, "fixture line {} must have four fields", line_index + 1);
        let document = fields[0];
        assert!(DOCUMENTS.contains(&document), "unknown document {document}");
        let index = fields[1]
            .parse::<usize>()
            .expect("snippet index must be a non-negative integer");
        let features = if fields[2] == "-" {
            Vec::new()
        } else {
            fields[2].split(',').map(str::to_owned).collect()
        };
        assert!(
            features.iter().all(|feature| matches!(feature.as_str(), "json")),
            "unsupported documentation feature list on line {}",
            line_index + 1
        );
        assert_eq!(fields[3], "run", "only executable snippets are supported");
        assert!(seen.insert((document.to_owned(), index)), "duplicate fixture row");
        let source = fs::read_to_string(root.join(document)).expect("read listed document");
        let extracted = document_snippets(&source, document);
        let snippet = extracted
            .get(index)
            .unwrap_or_else(|| panic!("{document}: missing Rust block {index}"));
        snippets.push(Snippet {
            document: document.to_owned(),
            index,
            features,
            source: snippet.1.clone(),
        });
    }

    for document in DOCUMENTS {
        let source = fs::read_to_string(root.join(document)).expect("read documented file");
        let extracted = document_snippets(&source, document);
        let listed = seen
            .iter()
            .filter_map(|(listed_document, index)| (listed_document == document).then_some(*index))
            .collect::<BTreeSet<_>>();
        let actual = (0..extracted.len()).collect::<BTreeSet<_>>();
        assert_eq!(
            listed, actual,
            "{document}: snippet list must match Rust blocks exactly"
        );
    }
    snippets
}

fn heading_slug(heading: &str) -> String {
    let mut slug = String::new();
    let mut dash_pending = false;
    for character in heading.trim().trim_start_matches('#').trim().to_lowercase().chars() {
        if character.is_alphanumeric() || character == '_' || character == '-' {
            if dash_pending && !slug.is_empty() && !slug.ends_with('-') {
                slug.push('-');
            }
            slug.push(character);
            dash_pending = false;
        } else if character.is_whitespace() {
            dash_pending = true;
        }
    }
    slug
}

fn check_relative_links(root: &Path, document_name: &str) {
    let document_path = root.join(document_name);
    let document = fs::read_to_string(&document_path).expect("read document for link check");
    let mut in_fence = false;
    let mut headings = BTreeSet::new();
    for line in document.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence && trimmed.starts_with('#') {
            headings.insert(heading_slug(trimmed));
        }
    }

    let link_pattern = regexless_links(&document);
    for (line_number, target) in link_pattern {
        if target.contains("://") || target.starts_with("mailto:") || target.starts_with('#') {
            if let Some(fragment) = target.strip_prefix('#') {
                assert!(
                    headings.contains(&heading_slug(fragment)),
                    "{document_name}:{line_number}: missing anchor #{fragment}"
                );
            }
            continue;
        }
        let (path_part, fragment) = target.split_once('#').unwrap_or((&target, ""));
        if path_part.is_empty() {
            if !fragment.is_empty() {
                assert!(
                    headings.contains(&heading_slug(fragment)),
                    "{document_name}:{line_number}: missing anchor #{fragment}"
                );
            }
            continue;
        }
        let linked = document_path.parent().unwrap().join(path_part.replace("%20", " "));
        assert!(
            linked.exists(),
            "{document_name}:{line_number}: missing local target {path_part}"
        );
        if !fragment.is_empty() && linked.is_file() && linked.extension().is_some_and(|extension| extension == "md") {
            let linked_document = fs::read_to_string(&linked).expect("read linked markdown target");
            let linked_headings = linked_document
                .lines()
                .filter(|line| line.trim().starts_with('#'))
                .map(|line| heading_slug(line.trim()))
                .collect::<BTreeSet<_>>();
            assert!(
                linked_headings.contains(&heading_slug(fragment)),
                "{document_name}:{line_number}: missing anchor {path_part}#{fragment}"
            );
        }
    }
}

fn regexless_links(document: &str) -> Vec<(usize, String)> {
    let mut links = Vec::new();
    let mut in_fence = false;
    for (line_index, line) in document.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let mut rest = line;
        while let Some(open) = rest.find("](") {
            let after = &rest[open + 2..];
            if let Some(close) = after.find(')') {
                links.push((line_index + 1, after[..close].trim_matches(['<', '>']).to_owned()));
                rest = &after[close + 1..];
            } else {
                break;
            }
        }
    }
    links
}

#[cfg(not(miri))]
#[derive(Debug)]
enum RunFailure {
    Prepare(String),
    Compile { diagnostic: String, compiler_ran: bool },
    Execute(String),
}

#[cfg(not(miri))]
impl RunFailure {
    fn description(&self) -> String {
        match self {
            Self::Prepare(diagnostic) => format!("prepare stage failed: {diagnostic}"),
            Self::Compile {
                diagnostic,
                compiler_ran,
            } => {
                format!("compile stage failed (compiler ran: {compiler_ran}): {diagnostic}")
            }
            Self::Execute(diagnostic) => format!("execute stage failed: {diagnostic}"),
        }
    }
}

#[cfg(not(miri))]
#[derive(Clone, Copy)]
enum Expectation {
    Run,
    CompileError { code: &'static str, text: &'static str },
    RuntimeFailure { marker: &'static str },
}

#[cfg(not(miri))]
fn run_group(
    root: &Path,
    features: &[String],
    snippets: &[Snippet],
    expectation: Expectation,
) -> Result<(), RunFailure> {
    let fixture = tempfile::tempdir()
        .map_err(|error| RunFailure::Prepare(format!("create temporary documentation fixture: {error}")))?;
    let fixture_name = fixture
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("fixture")
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>();
    let bins = fixture.path().join("src/bin");
    fs::create_dir_all(&bins)
        .map_err(|error| RunFailure::Prepare(format!("create snippet source directory: {error}")))?;
    let feature_text = features
        .iter()
        .map(|feature| format!("{feature:?}"))
        .collect::<Vec<_>>()
        .join(",");
    let manifest = format!(
        "[package]\nname=\"budget-doc-fixture\"\nversion=\"0.0.0\"\nedition=\"2024\"\n[workspace]\n[dependencies]\nqubit-budget={{path={:?},default-features=false,features=[{}]}}\n",
        root, feature_text,
    );
    fs::write(fixture.path().join("Cargo.toml"), manifest).map_err(|error| RunFailure::Prepare(error.to_string()))?;
    fs::copy(
        root.join("rust-toolchain.toml"),
        fixture.path().join("rust-toolchain.toml"),
    )
    .map_err(|error| RunFailure::Prepare(error.to_string()))?;
    // Keep Cargo's per-project configuration identical while placing the
    // fixture outside the repository tree.
    if let Ok(config) = fs::read(root.join(".cargo/config.toml")) {
        fs::create_dir_all(fixture.path().join(".cargo")).map_err(|error| RunFailure::Prepare(error.to_string()))?;
        fs::write(fixture.path().join(".cargo/config.toml"), config)
            .map_err(|error| RunFailure::Prepare(error.to_string()))?;
    }

    // Start from the tested package's lock snapshot and add only the isolated
    // fixture root. The dependency records remain those selected by that lock.
    let parent_lock =
        fs::read_to_string(root.join("Cargo.lock")).map_err(|error| RunFailure::Prepare(error.to_string()))?;
    let parent_lock = lock_as_dependency(&parent_lock, "qubit-budget", &["proptest", "qubit-atomic", "tempfile"]);
    let fixture_lock = format!(
        "{parent_lock}\n[[package]]\nname = \"budget-doc-fixture\"\nversion = \"0.0.0\"\ndependencies = [\n \"qubit-budget\",\n]\n"
    );
    fs::write(fixture.path().join("Cargo.lock"), fixture_lock)
        .map_err(|error| RunFailure::Prepare(error.to_string()))?;

    let mut binaries = Vec::new();
    for (serial, snippet) in snippets.iter().enumerate() {
        assert!(
            snippet.source.contains("fn main("),
            "{} Rust block {} must be a full program",
            snippet.document,
            snippet.index
        );
        assert!(
            !snippet.source.lines().any(|line| line.trim_start().starts_with("# ")),
            "{} Rust block {} must not contain hidden lines",
            snippet.document,
            snippet.index
        );
        let binary = format!("snippet_{fixture_name}_{serial}");
        fs::write(bins.join(format!("{binary}.rs")), &snippet.source)
            .map_err(|error| RunFailure::Prepare(error.to_string()))?;
        binaries.push(binary);
    }

    // Compare the fixture's reachable package identities and enabled features
    // with the parent package's all-features snapshot before compiling it.
    let snapshot = std::process::Command::new("cargo")
        .args([
            "tree",
            "--locked",
            "--offline",
            "--all-features",
            "--prefix",
            "none",
            "-e",
            "normal,build",
            "--format",
            "{p}|{f}",
        ])
        .current_dir(root)
        .output()
        .map_err(|error| RunFailure::Prepare(format!("could not inspect parent dependency snapshot: {error}")))?;
    if !snapshot.status.success() {
        return Err(RunFailure::Prepare(format!(
            "parent dependency snapshot failed: {}",
            String::from_utf8_lossy(&snapshot.stderr)
        )));
    }
    // Let Cargo prune unreachable packages from this derived copy of the
    // parent lock. The resulting graph is checked against the parent snapshot,
    // and all subsequent fixture builds use --locked.
    let fixture_tree = std::process::Command::new("cargo")
        .args([
            "tree",
            "--offline",
            "--prefix",
            "none",
            "-e",
            "normal,build",
            "--format",
            "{p}|{f}",
        ])
        .current_dir(fixture.path())
        .output()
        .map_err(|error| RunFailure::Prepare(format!("could not inspect fixture dependency graph: {error}")))?;
    if !fixture_tree.status.success() {
        return Err(RunFailure::Prepare(format!(
            "fixture dependency graph failed: {}",
            String::from_utf8_lossy(&fixture_tree.stderr)
        )));
    }
    let snapshot = dependency_features(&String::from_utf8_lossy(&snapshot.stdout));
    let fixture_dependencies = dependency_features(&String::from_utf8_lossy(&fixture_tree.stdout));
    for (package, features) in fixture_dependencies {
        if package.starts_with("budget-doc-fixture v") {
            continue;
        }
        let allowed = snapshot.get(&package).ok_or_else(|| {
            RunFailure::Prepare(format!("fixture dependency is absent from parent snapshot: {package}"))
        })?;
        if !features.is_subset(allowed) {
            return Err(RunFailure::Prepare(format!(
                "fixture enables features outside parent snapshot for {package}: {:?} not in {:?}",
                features, allowed
            )));
        }
    }

    // All feature-matrix test processes share this Cargo target directory.
    // Cargo serializes builds that use one target directory, while unique bin
    // names keep one fixture from replacing another fixture's executable.
    let fallback_target = tempfile::tempdir().map_err(|error| RunFailure::Prepare(error.to_string()))?;
    let inherited_target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from);
    let target = match inherited_target {
        Some(path) if path.is_absolute() => path,
        Some(path) => std::env::current_dir()
            .map_err(|error| RunFailure::Prepare(error.to_string()))?
            .join(path),
        None => fallback_target.path().to_path_buf(),
    };
    let output = std::process::Command::new("cargo")
        .args(["build", "--locked", "--offline", "--bins", "--message-format=json"])
        .current_dir(fixture.path())
        .env("CARGO_TARGET_DIR", &target)
        .output()
        .map_err(|error| RunFailure::Prepare(format!("could not start Cargo: {error}")))?;
    let mut artifacts = BTreeMap::new();
    let mut compiler_ran = false;
    let mut intended_diagnostic = false;
    let mut diagnostics = String::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if line.contains("\"reason\":\"compiler-message\"") {
            compiler_ran = true;
            diagnostics.push_str(line);
            diagnostics.push('\n');
            if let Expectation::CompileError { code, text } = expectation {
                intended_diagnostic |= line.contains(&format!("\"code\":{{\"code\":\"{code}\"")) && line.contains(text);
            }
        }
        if line.contains("\"reason\":\"compiler-artifact\"")
            && let Some(name) = json_string_field(line, "name")
            && let Some(executable) = json_string_field(line, "executable")
        {
            artifacts.insert(name, PathBuf::from(executable));
        }
    }
    if !output.status.success() {
        if let Expectation::CompileError { .. } = expectation {
            return if compiler_ran && intended_diagnostic {
                Ok(())
            } else {
                Err(RunFailure::Compile {
                    diagnostic: format!("{}\n{}", diagnostics, String::from_utf8_lossy(&output.stderr)),
                    compiler_ran,
                })
            };
        }
        return Err(RunFailure::Compile {
            diagnostic: format!("{}\n{}", diagnostics, String::from_utf8_lossy(&output.stderr)),
            compiler_ran,
        });
    }
    if matches!(expectation, Expectation::CompileError { .. }) {
        return Err(RunFailure::Compile {
            diagnostic: "expected compiler type error but compilation succeeded".to_owned(),
            compiler_ran,
        });
    }

    for (binary, snippet) in binaries.iter().zip(snippets) {
        let executable = artifacts.get(binary).ok_or_else(|| RunFailure::Compile {
            diagnostic: format!("Cargo emitted no executable artifact for unique bin {binary}"),
            compiler_ran,
        })?;
        let result = std::process::Command::new(executable).output().map_err(|error| {
            RunFailure::Execute(format!(
                "{}#{}: failed to launch executable: {error}",
                snippet.document, snippet.index
            ))
        })?;
        match expectation {
            Expectation::Run if !result.status.success() => {
                return Err(RunFailure::Execute(format!(
                    "{}#{} exited {:?}: {}",
                    snippet.document,
                    snippet.index,
                    result.status.code(),
                    String::from_utf8_lossy(&result.stderr)
                )));
            }
            Expectation::RuntimeFailure { marker }
                if result.status.success() || !String::from_utf8_lossy(&result.stderr).contains(marker) =>
            {
                return Err(RunFailure::Execute(format!(
                    "{}#{} did not fail with marker {marker:?}: exit {:?}, stderr {}",
                    snippet.document,
                    snippet.index,
                    result.status.code(),
                    String::from_utf8_lossy(&result.stderr)
                )));
            }
            Expectation::RuntimeFailure { .. } => return Ok(()),
            _ => (),
        }
    }
    Ok(())
}

#[cfg(not(miri))]
fn json_string_field(line: &str, field: &str) -> Option<String> {
    let needle = format!("\"{field}\":\"");
    let start = line.find(&needle)? + needle.len();
    let bytes = line.as_bytes();
    let mut value = String::new();
    let mut index = start;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => return Some(value),
            b'\\' if index + 1 < bytes.len() => {
                index += 1;
                value.push(bytes[index] as char);
            }
            byte => value.push(byte as char),
        }
        index += 1;
    }
    None
}

#[cfg(not(miri))]
fn dependency_features(tree: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut dependencies = BTreeMap::new();
    for line in tree.lines() {
        let Some((package, features)) = line.split_once('|') else {
            continue;
        };
        let features = features
            .split(',')
            .filter(|feature| !feature.is_empty())
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        dependencies
            .entry(package.to_owned())
            .or_insert_with(BTreeSet::new)
            .extend(features);
    }
    dependencies
}

#[cfg(not(miri))]
fn lock_as_dependency(lock: &str, package_name: &str, dev_dependencies: &[&str]) -> String {
    let mut in_package = false;
    let mut in_dependencies = false;
    let mut result = String::new();
    for line in lock.lines() {
        if line == "[[package]]" {
            in_package = false;
            in_dependencies = false;
        }
        if line == format!("name = \"{package_name}\"") {
            in_package = true;
        }
        if in_package && line == "dependencies = [" {
            in_dependencies = true;
        } else if in_dependencies && line == "]" {
            in_dependencies = false;
        } else if in_dependencies
            && dev_dependencies
                .iter()
                .any(|dependency| line.trim() == format!("\"{dependency}\","))
        {
            continue;
        }
        result.push_str(line);
        result.push('\n');
    }
    result
}

#[test]
fn test_documentation_local_links_resolve() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for document in DOCUMENTS {
        check_relative_links(&root, document);
    }
}

#[cfg(not(miri))]
#[test]
fn test_documentation_rust_blocks_build_and_run_verbatim() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let snippets = parse_manifest(&root);
    let mut groups: BTreeMap<Vec<String>, Vec<Snippet>> = BTreeMap::new();
    for snippet in snippets {
        groups.entry(snippet.features.clone()).or_default().push(snippet);
    }
    for (features, snippets) in groups {
        run_group(&root, &features, &snippets, Expectation::Run)
            .unwrap_or_else(|failure| panic!("{}", failure.description()));
    }
}

#[cfg(not(miri))]
#[test]
fn test_documentation_runner_rejects_compile_and_runtime_mutations() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let guide =
        fs::read_to_string(root.join("doc/user_guide.md")).expect("read English guide for disposable mutations");
    let duration = document_snippets(&guide, "doc/user_guide.md")
        .into_iter()
        .find(|(index, _)| *index == 4)
        .expect("duration program is listed at index 4")
        .1;

    let compile_mutation = duration.replace(
        "Result<(), Box<dyn std::error::Error>>",
        "Result<(), qubit_budget::InsufficientBudgetError<&'static str, u32>>",
    );
    assert_ne!(compile_mutation, duration, "compile mutation must change the program");
    let compile_result = run_group(
        &root,
        &[],
        &[Snippet {
            document: "doc/user_guide.md".to_owned(),
            index: 4,
            features: Vec::new(),
            source: compile_mutation,
        }],
        Expectation::CompileError {
            code: "E0277",
            text: "couldn't convert the error",
        },
    );
    assert!(
        compile_result.is_ok(),
        "runner must identify the intended type diagnostic: {}",
        compile_result
            .err()
            .map(|failure| failure.description())
            .unwrap_or_default()
    );

    let runtime_mutation = duration.replace(
        "assert_eq!(attempts.used(), 1);",
        "assert_eq!(attempts.used(), 99, \"DOC_RUNTIME_NEGATIVE_MARKER\");",
    );
    assert_ne!(runtime_mutation, duration, "runtime mutation must change the assertion");
    let runtime_result = run_group(
        &root,
        &[],
        &[Snippet {
            document: "doc/user_guide.md".to_owned(),
            index: 4,
            features: Vec::new(),
            source: runtime_mutation,
        }],
        Expectation::RuntimeFailure {
            marker: "DOC_RUNTIME_NEGATIVE_MARKER",
        },
    );
    assert!(
        runtime_result.is_ok(),
        "runner must observe the intended runtime assertion failure: {}",
        runtime_result
            .err()
            .map(|failure| failure.description())
            .unwrap_or_default()
    );
}
