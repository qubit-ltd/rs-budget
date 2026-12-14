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
                panic!(
                    "{name}: unsupported Rust fence mode at line {}: {info}",
                    line_index + 1
                );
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
        assert_eq!(
            fields.len(),
            4,
            "fixture line {} must have four fields",
            line_index + 1
        );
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
            features
                .iter()
                .all(|feature| matches!(feature.as_str(), "json")),
            "unsupported documentation feature list on line {}",
            line_index + 1
        );
        assert_eq!(fields[3], "run", "only executable snippets are supported");
        assert!(
            seen.insert((document.to_owned(), index)),
            "duplicate fixture row"
        );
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
    for character in heading
        .trim()
        .trim_start_matches('#')
        .trim()
        .to_lowercase()
        .chars()
    {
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
        let linked = document_path
            .parent()
            .unwrap()
            .join(path_part.replace("%20", " "));
        assert!(
            linked.exists(),
            "{document_name}:{line_number}: missing local target {path_part}"
        );
        if !fragment.is_empty()
            && linked.is_file()
            && linked
                .extension()
                .is_some_and(|extension| extension == "md")
        {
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
                links.push((
                    line_index + 1,
                    after[..close].trim_matches(['<', '>']).to_owned(),
                ));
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
    Compile {
        diagnostic: String,
        compiler_ran: bool,
    },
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
#[derive(Debug)]
enum Json {
    Null,
    Bool(bool),
    Number(i64),
    String(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

#[cfg(not(miri))]
impl Json {
    fn parse(input: &str) -> Result<Self, String> {
        let mut parser = JsonParser { input, offset: 0 };
        let value = parser.value()?;
        parser.whitespace();
        if parser.offset != input.len() {
            return Err("trailing characters after JSON value".to_owned());
        }
        Ok(value)
    }

    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Self::Object(fields) => fields.get(key),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[Json]> {
        match self {
            Self::Array(values) => Some(values),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    fn as_number(&self) -> Option<usize> {
        match self {
            Self::Number(value) => usize::try_from(*value).ok(),
            _ => None,
        }
    }
}

#[cfg(not(miri))]
struct JsonParser<'a> {
    input: &'a str,
    offset: usize,
}

#[cfg(not(miri))]
impl JsonParser<'_> {
    fn whitespace(&mut self) {
        while self
            .input
            .as_bytes()
            .get(self.offset)
            .is_some_and(u8::is_ascii_whitespace)
        {
            self.offset += 1;
        }
    }

    fn value(&mut self) -> Result<Json, String> {
        self.whitespace();
        match self.input.as_bytes().get(self.offset).copied() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => self.string().map(Json::String),
            Some(b't') if self.take_word("true") => Ok(Json::Bool(true)),
            Some(b'f') if self.take_word("false") => Ok(Json::Bool(false)),
            Some(b'n') if self.take_word("null") => Ok(Json::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(format!("invalid JSON value at byte {}", self.offset)),
        }
    }

    fn take_word(&mut self, word: &str) -> bool {
        if self.input[self.offset..].starts_with(word) {
            self.offset += word.len();
            true
        } else {
            false
        }
    }

    fn object(&mut self) -> Result<Json, String> {
        self.offset += 1;
        let mut fields = BTreeMap::new();
        loop {
            self.whitespace();
            if self.input.as_bytes().get(self.offset) == Some(&b'}') {
                self.offset += 1;
                return Ok(Json::Object(fields));
            }
            if self.input.as_bytes().get(self.offset) != Some(&b'"') {
                return Err(format!("expected object key at byte {}", self.offset));
            }
            let key = self.string()?;
            self.whitespace();
            if self.input.as_bytes().get(self.offset) != Some(&b':') {
                return Err(format!("expected colon at byte {}", self.offset));
            }
            self.offset += 1;
            fields.insert(key, self.value()?);
            self.whitespace();
            match self.input.as_bytes().get(self.offset) {
                Some(b',') => self.offset += 1,
                Some(b'}') => {
                    self.offset += 1;
                    return Ok(Json::Object(fields));
                }
                _ => {
                    return Err(format!(
                        "expected comma or object end at byte {}",
                        self.offset
                    ));
                }
            }
        }
    }

    fn array(&mut self) -> Result<Json, String> {
        self.offset += 1;
        let mut values = Vec::new();
        loop {
            self.whitespace();
            if self.input.as_bytes().get(self.offset) == Some(&b']') {
                self.offset += 1;
                return Ok(Json::Array(values));
            }
            values.push(self.value()?);
            self.whitespace();
            match self.input.as_bytes().get(self.offset) {
                Some(b',') => self.offset += 1,
                Some(b']') => {
                    self.offset += 1;
                    return Ok(Json::Array(values));
                }
                _ => {
                    return Err(format!(
                        "expected comma or array end at byte {}",
                        self.offset
                    ));
                }
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.offset += 1;
        let mut value = String::new();
        while self.offset < self.input.len() {
            let character = self.input[self.offset..].chars().next().unwrap();
            self.offset += character.len_utf8();
            match character {
                '"' => return Ok(value),
                '\\' => {
                    let escaped = self
                        .input
                        .as_bytes()
                        .get(self.offset)
                        .copied()
                        .ok_or_else(|| "unterminated JSON escape".to_owned())?;
                    self.offset += 1;
                    match escaped {
                        b'"' => value.push('"'),
                        b'\\' => value.push('\\'),
                        b'/' => value.push('/'),
                        b'b' => value.push('\u{0008}'),
                        b'f' => value.push('\u{000c}'),
                        b'n' => value.push('\n'),
                        b'r' => value.push('\r'),
                        b't' => value.push('\t'),
                        b'u' => value.push(self.unicode_escape()?),
                        _ => {
                            return Err(format!("invalid JSON escape at byte {}", self.offset - 1));
                        }
                    }
                }
                character if character < ' ' => {
                    return Err("control character in JSON string".to_owned());
                }
                character => value.push(character),
            }
        }
        Err("unterminated JSON string".to_owned())
    }

    fn unicode_escape(&mut self) -> Result<char, String> {
        let first = self.hex_quad()?;
        let scalar = if (0xd800..=0xdbff).contains(&first) {
            if !self.input[self.offset..].starts_with("\\u") {
                return Err("unpaired high surrogate in JSON string".to_owned());
            }
            self.offset += 2;
            let second = self.hex_quad()?;
            if !(0xdc00..=0xdfff).contains(&second) {
                return Err("invalid low surrogate in JSON string".to_owned());
            }
            0x10000 + ((first - 0xd800) << 10) + second - 0xdc00
        } else if (0xdc00..=0xdfff).contains(&first) {
            return Err("unpaired low surrogate in JSON string".to_owned());
        } else {
            first
        };
        char::from_u32(scalar).ok_or_else(|| "invalid Unicode scalar in JSON string".to_owned())
    }

    fn hex_quad(&mut self) -> Result<u32, String> {
        let end = self.offset + 4;
        let digits = self
            .input
            .get(self.offset..end)
            .ok_or_else(|| "short Unicode escape".to_owned())?;
        let value =
            u32::from_str_radix(digits, 16).map_err(|_| "invalid Unicode escape".to_owned())?;
        self.offset = end;
        Ok(value)
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.offset;
        while self
            .input
            .as_bytes()
            .get(self.offset)
            .is_some_and(|byte| byte.is_ascii_digit() || *byte == b'-')
        {
            self.offset += 1;
        }
        self.input[start..self.offset]
            .parse::<i64>()
            .map(Json::Number)
            .map_err(|_| format!("invalid integer at byte {start}"))
    }
}

#[cfg(not(miri))]
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct PackageIdentity {
    name: String,
    version: String,
    source: Option<String>,
    checksum: Option<String>,
}

#[cfg(not(miri))]
fn verify_reachable_identities(
    parent: &str,
    fixture: &str,
    parent_lock: &str,
    fixture_lock: &str,
) -> Result<(), RunFailure> {
    let parent = Json::parse(parent)
        .map_err(|error| RunFailure::Prepare(format!("parse parent cargo metadata: {error}")))?;
    let fixture = Json::parse(fixture)
        .map_err(|error| RunFailure::Prepare(format!("parse fixture cargo metadata: {error}")))?;
    let parent_packages = metadata_packages(&parent)?;
    let fixture_packages = metadata_packages(&fixture)?;
    let fixture_ids = reachable_package_ids(&fixture)?;
    let parent_lock_checksums = lock_checksums(parent_lock);
    let fixture_lock_checksums = lock_checksums(fixture_lock);
    let fixture_root_id = fixture
        .get("resolve")
        .and_then(|resolve| resolve.get("root"))
        .and_then(Json::as_str)
        .ok_or_else(|| {
            RunFailure::Prepare("fixture metadata has no resolve.root package ID".to_owned())
        })?;
    let fixture_root = fixture_packages.get(fixture_root_id).ok_or_else(|| {
        RunFailure::Prepare(format!(
            "fixture resolve.root package is missing from metadata: {fixture_root_id}"
        ))
    })?;
    let fixture_root_lock_identity = fixture_lock_checksums.get(&(
        fixture_root.name.clone(),
        fixture_root.version.clone(),
        None,
    ));
    if fixture_root.name != "budget-doc-fixture"
        || fixture_root.version != "0.0.0"
        || fixture_root.source.is_some()
        || fixture_root.checksum.is_some()
        || fixture_root_lock_identity.is_none()
        || fixture_root_lock_identity.is_some_and(Option::is_some)
    {
        return Err(RunFailure::Prepare(format!(
            "fixture root local identity mismatch: expected budget-doc-fixture 0.0.0 source=None checksum=None; actual {} {} source={:?} checksum={:?}",
            fixture_root.name, fixture_root.version, fixture_root.source, fixture_root.checksum
        )));
    }
    let parent_identities = parent_packages
        .values()
        .map(|metadata_identity| {
            let key = (
                metadata_identity.name.clone(),
                metadata_identity.version.clone(),
                metadata_identity.source.clone(),
            );
            let identity = PackageIdentity {
                checksum: parent_lock_checksums.get(&key).and_then(Clone::clone),
                ..metadata_identity.clone()
            };
            (
                identity.name.clone(),
                identity.version.clone(),
                identity.source.clone(),
                identity.checksum.clone(),
            )
        })
        .collect::<BTreeSet<_>>();
    for id in fixture_ids {
        let actual = fixture_packages.get(&id).ok_or_else(|| {
            RunFailure::Prepare(format!(
                "reachable fixture package is missing from metadata: {id}"
            ))
        })?;
        if id == fixture_root_id {
            continue;
        }
        let expected = parent_packages
            .values()
            .find(|candidate| {
                candidate.name == actual.name
                    && candidate.version == actual.version
                    && candidate.source == actual.source
            })
            .map(|metadata_identity| {
                let key = (
                    metadata_identity.name.clone(),
                    metadata_identity.version.clone(),
                    metadata_identity.source.clone(),
                );
                PackageIdentity {
                    checksum: parent_lock_checksums.get(&key).and_then(Clone::clone),
                    ..metadata_identity.clone()
                }
            });
        let expected = expected.unwrap_or_else(|| PackageIdentity {
            name: "<absent from parent lock>".to_owned(),
            version: "<absent>".to_owned(),
            source: None,
            checksum: None,
        });
        let lock_checksum = fixture_lock_checksums.get(&(
            actual.name.clone(),
            actual.version.clone(),
            actual.source.clone(),
        ));
        let actual_checksum = lock_checksum.and_then(Clone::clone);
        let actual_matches_lock = lock_checksum.is_some();
        let parent_contains = parent_identities.contains(&(
            actual.name.clone(),
            actual.version.clone(),
            actual.source.clone(),
            actual_checksum.clone(),
        ));
        if !parent_contains || !actual_matches_lock {
            return Err(RunFailure::Prepare(format!(
                "dependency identity mismatch: expected {} {} source={:?} checksum={:?}; actual {} {} source={:?} checksum={:?} (fixture lock checksum={:?})",
                expected.name,
                expected.version,
                expected.source,
                expected.checksum,
                actual.name,
                actual.version,
                actual.source,
                actual_checksum,
                lock_checksum.and_then(Option::as_ref)
            )));
        }
    }
    Ok(())
}

#[cfg(not(miri))]
fn metadata_packages(metadata: &Json) -> Result<BTreeMap<String, PackageIdentity>, RunFailure> {
    let packages = metadata
        .get("packages")
        .and_then(Json::as_array)
        .ok_or_else(|| RunFailure::Prepare("cargo metadata has no packages array".to_owned()))?;
    let mut result = BTreeMap::new();
    for package in packages {
        let field = |name: &str| package.get(name).and_then(Json::as_str).map(str::to_owned);
        let id = field("id")
            .ok_or_else(|| RunFailure::Prepare("cargo metadata package has no id".to_owned()))?;
        let identity = PackageIdentity {
            name: field("name")
                .ok_or_else(|| RunFailure::Prepare(format!("package {id} has no name")))?,
            version: field("version")
                .ok_or_else(|| RunFailure::Prepare(format!("package {id} has no version")))?,
            source: field("source"),
            checksum: field("checksum"),
        };
        result.insert(id, identity);
    }
    Ok(result)
}

#[cfg(not(miri))]
fn reachable_package_ids(metadata: &Json) -> Result<BTreeSet<String>, RunFailure> {
    let nodes = metadata
        .get("resolve")
        .and_then(|resolve| resolve.get("nodes"))
        .and_then(Json::as_array)
        .ok_or_else(|| {
            RunFailure::Prepare("cargo metadata has no resolved dependency nodes".to_owned())
        })?;
    let mut ids = BTreeSet::new();
    for node in nodes {
        if let Some(id) = node.get("id").and_then(Json::as_str) {
            ids.insert(id.to_owned());
        }
    }
    Ok(ids)
}

#[cfg(not(miri))]
fn lock_checksums(lock: &str) -> BTreeMap<(String, String, Option<String>), Option<String>> {
    let mut result = BTreeMap::new();
    let mut package: BTreeMap<String, String> = BTreeMap::new();
    let finish = |package: &BTreeMap<String, String>, result: &mut BTreeMap<_, _>| {
        if let (Some(name), Some(version)) = (package.get("name"), package.get("version")) {
            result.insert(
                (
                    name.clone(),
                    version.clone(),
                    package.get("source").cloned(),
                ),
                package.get("checksum").cloned(),
            );
        }
    };
    for line in lock.lines() {
        if line == "[[package]]" {
            finish(&package, &mut result);
            package.clear();
        } else if let Some((key, value)) = line.split_once(" = ") {
            if matches!(key, "name" | "version" | "source" | "checksum") {
                package.insert(key.to_owned(), value.trim_matches('"').to_owned());
            }
        }
    }
    finish(&package, &mut result);
    result
}

#[cfg(not(miri))]
#[derive(Clone, Copy)]
enum Expectation {
    Run,
    CompileError {
        code: &'static str,
        text: &'static str,
        binary_index: usize,
        source_line: usize,
        source_column: usize,
    },
    RuntimeFailure {
        marker: &'static str,
    },
}

#[cfg(not(miri))]
fn run_group(
    root: &Path,
    features: &[String],
    snippets: &[Snippet],
    expectation: Expectation,
) -> Result<(), RunFailure> {
    let fixture = tempfile::Builder::new()
        .prefix("片段-")
        .tempdir()
        .map_err(|error| {
            RunFailure::Prepare(format!("create temporary documentation fixture: {error}"))
        })?;
    let fixture_name = fixture
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("fixture")
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>();
    let bins = fixture.path().join("src/bin");
    fs::create_dir_all(&bins).map_err(|error| {
        RunFailure::Prepare(format!("create snippet source directory: {error}"))
    })?;
    let feature_text = features
        .iter()
        .map(|feature| format!("{feature:?}"))
        .collect::<Vec<_>>()
        .join(",");
    let manifest = format!(
        "[package]\nname=\"budget-doc-fixture\"\nversion=\"0.0.0\"\nedition=\"2024\"\n[workspace]\n[dependencies]\nqubit-budget={{path={:?},default-features=false,features=[{}]}}\n",
        root, feature_text,
    );
    fs::write(fixture.path().join("Cargo.toml"), manifest)
        .map_err(|error| RunFailure::Prepare(error.to_string()))?;
    fs::copy(
        root.join("rust-toolchain.toml"),
        fixture.path().join("rust-toolchain.toml"),
    )
    .map_err(|error| RunFailure::Prepare(error.to_string()))?;
    // Keep Cargo's per-project configuration identical while placing the
    // fixture outside the repository tree.
    if let Ok(config) = fs::read(root.join(".cargo/config.toml")) {
        fs::create_dir_all(fixture.path().join(".cargo"))
            .map_err(|error| RunFailure::Prepare(error.to_string()))?;
        fs::write(fixture.path().join(".cargo/config.toml"), config)
            .map_err(|error| RunFailure::Prepare(error.to_string()))?;
    }

    // Start from the tested package's lock snapshot and add only the isolated
    // fixture root. The dependency records remain those selected by that lock.
    let parent_lock_bytes = fs::read(root.join("Cargo.lock"))
        .map_err(|error| RunFailure::Prepare(error.to_string()))?;
    let parent_lock_text = String::from_utf8_lossy(&parent_lock_bytes);
    let parent_lock = lock_as_dependency(
        &parent_lock_text,
        "qubit-budget",
        &["proptest", "qubit-atomic", "tempfile"],
    );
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
            !snippet
                .source
                .lines()
                .any(|line| line.trim_start().starts_with("# ")),
            "{} Rust block {} must not contain hidden lines",
            snippet.document,
            snippet.index
        );
        let binary = format!("snippet_{fixture_name}_{serial}");
        fs::write(bins.join(format!("{binary}.rs")), &snippet.source)
            .map_err(|error| RunFailure::Prepare(error.to_string()))?;
        binaries.push(binary);
    }

    // Resolve the parent and fixture from their lock snapshots, then compare
    // complete identities only for packages reachable from this fixture.
    let snapshot = std::process::Command::new("cargo")
        .args([
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
            "--all-features",
        ])
        .current_dir(root)
        .output()
        .map_err(|error| {
            RunFailure::Prepare(format!(
                "could not inspect parent dependency snapshot: {error}"
            ))
        })?;
    if !snapshot.status.success() {
        return Err(RunFailure::Prepare(format!(
            "parent dependency snapshot failed: {}",
            String::from_utf8_lossy(&snapshot.stderr)
        )));
    }
    let fixture_metadata = std::process::Command::new("cargo")
        .args(["metadata", "--offline", "--format-version", "1"])
        .current_dir(fixture.path())
        .output()
        .map_err(|error| {
            RunFailure::Prepare(format!(
                "could not inspect fixture dependency graph: {error}"
            ))
        })?;
    if !fixture_metadata.status.success() {
        return Err(RunFailure::Prepare(format!(
            "fixture dependency graph failed: {}",
            String::from_utf8_lossy(&fixture_metadata.stderr)
        )));
    }
    let derived_lock = fs::read(fixture.path().join("Cargo.lock"))
        .map_err(|error| RunFailure::Prepare(format!("read derived fixture lock: {error}")))?;
    let derived_lock_text = String::from_utf8_lossy(&derived_lock);
    verify_reachable_identities(
        &String::from_utf8_lossy(&snapshot.stdout),
        &String::from_utf8_lossy(&fixture_metadata.stdout),
        &parent_lock_text,
        &derived_lock_text,
    )?;
    if fs::read(root.join("Cargo.lock")).map_err(|error| RunFailure::Prepare(error.to_string()))?
        != parent_lock_bytes
    {
        return Err(RunFailure::Prepare(
            "parent Cargo.lock bytes changed during dependency verification".to_owned(),
        ));
    }
    // Metadata may prune the copied lock and add the fixture root record.
    // Capture that derived lock only after its reachable identities pass.
    // All feature-matrix test processes share this Cargo target directory.
    // Cargo serializes builds that use one target directory, while unique bin
    // names keep one fixture from replacing another fixture's executable.
    let fallback_target =
        tempfile::tempdir().map_err(|error| RunFailure::Prepare(error.to_string()))?;
    let inherited_target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from);
    let target = match inherited_target {
        Some(path) if path.is_absolute() => path,
        Some(path) => std::env::current_dir()
            .map_err(|error| RunFailure::Prepare(error.to_string()))?
            .join(path),
        None => fallback_target.path().to_path_buf(),
    };
    let output = std::process::Command::new("cargo")
        .args([
            "build",
            "--locked",
            "--offline",
            "--bins",
            "--message-format=json",
        ])
        .current_dir(fixture.path())
        .env("CARGO_TARGET_DIR", &target)
        .output()
        .map_err(|error| RunFailure::Prepare(format!("could not start Cargo: {error}")))?;
    let mut artifacts = BTreeMap::new();
    let mut compiler_ran = false;
    let mut diagnostics = String::new();
    let mut intended_diagnostic = false;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let event = Json::parse(line).map_err(|error| RunFailure::Compile {
            diagnostic: format!("invalid Cargo JSON message ({error}): {line}"),
            compiler_ran,
        })?;
        let Some(reason) = event.get("reason").and_then(Json::as_str) else {
            continue;
        };
        if reason == "compiler-message" {
            compiler_ran = true;
            diagnostics.push_str(line);
            diagnostics.push('\n');
            if let Expectation::CompileError {
                code,
                text,
                binary_index,
                source_line,
                source_column,
            } = expectation
            {
                let message = event.get("message");
                let target_name = event
                    .get("target")
                    .and_then(|target| target.get("name"))
                    .and_then(Json::as_str);
                let diagnostic_code = message
                    .and_then(|message| message.get("code"))
                    .and_then(|code| code.get("code"))
                    .and_then(Json::as_str);
                let message_text = message
                    .and_then(|message| message.get("message"))
                    .and_then(Json::as_str);
                let source_path = format!("src/bin/{}.rs", binaries[binary_index]);
                let primary_span_matches = message
                    .and_then(|message| message.get("spans"))
                    .and_then(Json::as_array)
                    .is_some_and(|spans| {
                        spans.iter().any(|span| {
                            span.get("is_primary").and_then(Json::as_bool) == Some(true)
                                && span.get("file_name").and_then(Json::as_str)
                                    == Some(source_path.as_str())
                                && span.get("line_start").and_then(Json::as_number)
                                    == Some(source_line)
                                && span.get("column_start").and_then(Json::as_number)
                                    == Some(source_column)
                        })
                    });
                intended_diagnostic |= target_name == Some(binaries[binary_index].as_str())
                    && diagnostic_code == Some(code)
                    && message_text.is_some_and(|message| message.contains(text))
                    && primary_span_matches;
            }
        }
        if reason == "compiler-artifact"
            && event
                .get("target")
                .and_then(|target| target.get("kind"))
                .and_then(Json::as_array)
                .is_some_and(|kinds| kinds.iter().any(|kind| kind.as_str() == Some("bin")))
            && let Some(name) = event
                .get("target")
                .and_then(|target| target.get("name"))
                .and_then(Json::as_str)
            && let Some(executable) = event.get("executable").and_then(Json::as_str)
        {
            artifacts.insert(name.to_owned(), PathBuf::from(executable));
        }
    }
    let lock_after_build = fs::read(fixture.path().join("Cargo.lock"))
        .map_err(|error| RunFailure::Prepare(format!("read fixture lock after build: {error}")))?;
    if derived_lock != lock_after_build {
        return Err(RunFailure::Prepare(
            "fixture Cargo.lock changed after dependency verification".to_owned(),
        ));
    }
    if fs::read(root.join("Cargo.lock")).map_err(|error| RunFailure::Prepare(error.to_string()))?
        != parent_lock_bytes
    {
        return Err(RunFailure::Prepare(
            "parent Cargo.lock bytes changed during snippet build".to_owned(),
        ));
    }
    if !output.status.success() {
        if let Expectation::CompileError { .. } = expectation {
            return if compiler_ran && intended_diagnostic {
                Ok(())
            } else {
                Err(RunFailure::Compile {
                    diagnostic: format!(
                        "{}\n{}",
                        diagnostics,
                        String::from_utf8_lossy(&output.stderr)
                    ),
                    compiler_ran,
                })
            };
        }
        return Err(RunFailure::Compile {
            diagnostic: format!(
                "{}\n{}",
                diagnostics,
                String::from_utf8_lossy(&output.stderr)
            ),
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
        let result = std::process::Command::new(executable)
            .output()
            .map_err(|error| {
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
                if result.status.success()
                    || !String::from_utf8_lossy(&result.stderr).contains(marker) =>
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
fn test_reachable_same_name_non_root_still_requires_parent_lock_identity() {
    let parent_metadata = r#"{
        "packages":[{"id":"registry+https://github.com/rust-lang/crates.io-index#budget-doc-fixture@1.0.0","name":"budget-doc-fixture","version":"1.0.0","source":"registry+https://github.com/rust-lang/crates.io-index","checksum":null}],
        "resolve":{"root":null,"nodes":[]}
    }"#;
    let fixture_metadata = r#"{
        "packages":[
            {"id":"path+file:///tmp/fixture#budget-doc-fixture@0.0.0","name":"budget-doc-fixture","version":"0.0.0","source":null,"checksum":null},
            {"id":"registry+https://github.com/rust-lang/crates.io-index#budget-doc-fixture@1.0.0","name":"budget-doc-fixture","version":"1.0.0","source":"registry+https://github.com/rust-lang/crates.io-index","checksum":null}
        ],
        "resolve":{"root":"path+file:///tmp/fixture#budget-doc-fixture@0.0.0","nodes":[{"id":"path+file:///tmp/fixture#budget-doc-fixture@0.0.0"},{"id":"registry+https://github.com/rust-lang/crates.io-index#budget-doc-fixture@1.0.0"}]}
    }"#;
    let parent_lock = r#"[[package]]
name = "budget-doc-fixture"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "parent-checksum"
"#;
    let fixture_lock = r#"[[package]]
name = "budget-doc-fixture"
version = "0.0.0"

[[package]]
name = "budget-doc-fixture"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "fixture-checksum"
"#;

    let failure =
        verify_reachable_identities(parent_metadata, fixture_metadata, parent_lock, fixture_lock)
            .expect_err("same-name non-root package must not inherit the fixture root exemption");
    let description = failure.description();
    assert!(
        description.contains("dependency identity mismatch"),
        "{description}"
    );
    assert!(description.contains("parent-checksum"), "{description}");
    assert!(description.contains("fixture-checksum"), "{description}");
}

#[cfg(not(miri))]
#[test]
fn test_cargo_json_decodes_utf8_and_unicode_escaped_artifact_paths() {
    for encoded_path in ["/tmp/片段/main", "/tmp/\\u7247\\u6bb5/main"] {
        let event = format!(
            "{{\"reason\":\"compiler-artifact\",\"target\":{{\"name\":\"example\",\"kind\":[\"bin\"]}},\"executable\":\"{encoded_path}\"}}"
        );
        let json = Json::parse(&event).expect("parse Cargo JSON event");
        assert_eq!(
            json.get("reason").and_then(Json::as_str),
            Some("compiler-artifact")
        );
        assert_eq!(
            json.get("target")
                .and_then(|target| target.get("name"))
                .and_then(Json::as_str),
            Some("example")
        );
        assert_eq!(
            json.get("executable").and_then(Json::as_str),
            Some("/tmp/片段/main")
        );
    }
}

#[cfg(not(miri))]
#[test]
fn test_documentation_rust_blocks_build_and_run_verbatim() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let snippets = parse_manifest(&root);
    let mut groups: BTreeMap<Vec<String>, Vec<Snippet>> = BTreeMap::new();
    for snippet in snippets {
        groups
            .entry(snippet.features.clone())
            .or_default()
            .push(snippet);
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
    let guide = fs::read_to_string(root.join("doc/user_guide.md"))
        .expect("read English guide for disposable mutations");
    let duration = document_snippets(&guide, "doc/user_guide.md")
        .into_iter()
        .find(|(index, _)| *index == 4)
        .expect("duration program is listed at index 4")
        .1;

    let compile_mutation = duration.replace(
        "Result<(), Box<dyn std::error::Error>>",
        "Result<(), qubit_budget::InsufficientBudgetError<&'static str, u32>>",
    );
    assert_ne!(
        compile_mutation, duration,
        "compile mutation must change the program"
    );
    run_group(
        &root,
        &[],
        &[Snippet {
            document: "doc/user_guide.md".to_owned(),
            index: 4,
            features: Vec::new(),
            source: duration.clone(),
        }],
        Expectation::Run,
    )
    .unwrap_or_else(|failure| {
        panic!(
            "unmutated snippet must run before negative assertions: {}",
            failure.description()
        )
    });
    let source_line = compile_mutation
        .lines()
        .position(|line| line.contains("try_consume(Duration::from_secs(2))?;"))
        .expect("type mutation is located on the try_consume expression")
        + 1;
    let source_column = compile_mutation
        .lines()
        .nth(source_line - 1)
        .and_then(|line| line.find('?'))
        .expect("type mutation has a question-mark conversion site")
        + 1;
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
            binary_index: 0,
            source_line,
            source_column,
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
    assert_ne!(
        runtime_mutation, duration,
        "runtime mutation must change the assertion"
    );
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
