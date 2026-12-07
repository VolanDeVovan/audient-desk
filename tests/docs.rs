//! The docs against the code: what `docs/` says must be what the tree
//! holds, so a doc cannot fall behind unnoticed.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: impl AsRef<Path>) -> String {
    let path = root().join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The fenced blocks of a markdown text opened with this language.
fn fenced<'a>(text: &'a str, lang: &str) -> Vec<Vec<&'a str>> {
    let open = format!("```{lang}");
    let mut blocks = Vec::new();
    let mut block: Option<Vec<&str>> = None;
    for line in text.lines() {
        match &mut block {
            None if line.trim_end() == open => block = Some(Vec::new()),
            None => {}
            Some(_) if line.trim_end() == "```" => blocks.extend(block.take()),
            Some(lines) => lines.push(line.trim_end()),
        }
    }
    blocks
}

/// The text outside fenced blocks.
fn prose(text: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with("```") {
            inside = !inside;
        } else if !inside {
            out += line;
            out.push('\n');
        }
    }
    out
}

/// Every word in a `code span` of the prose.
fn code_words(text: &str) -> BTreeSet<String> {
    let prose = prose(text);
    let mut words = BTreeSet::new();
    for span in prose.split('`').skip(1).step_by(2) {
        for word in span.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
            words.insert(word.to_string());
        }
    }
    words
}

/// The keys of a profile file that are schema, not data: the names of the
/// roles, of the buses in a routing table and of the function key modes
/// are the file's own.
fn schema_keys(table: &toml::Table, keys: &mut BTreeSet<String>) {
    for (key, value) in table {
        keys.insert(key.clone());
        let named_by_the_file = matches!(key.as_str(), "entities" | "cue" | "mono_sum" | "codes");
        match value {
            toml::Value::Table(t) if named_by_the_file => {
                for v in t.values() {
                    if let toml::Value::Table(t) = v {
                        schema_keys(t, keys);
                    }
                }
            }
            toml::Value::Table(t) => schema_keys(t, keys),
            toml::Value::Array(a) => {
                for v in a {
                    if let toml::Value::Table(t) = v {
                        schema_keys(t, keys);
                    }
                }
            }
            _ => {}
        }
    }
}

const PROFILE: &str = "src/profile/id14mk2.toml";

/// profiles.md shows the schema by excerpts of the built-in profile. An
/// excerpt that is no longer in the file is a doc that fell behind; the
/// file itself is parsed by the profile's own tests.
#[test]
fn the_profile_examples_are_the_built_in_profile() {
    let doc = read("docs/profiles.md");
    let file = read(PROFILE);
    let file: Vec<&str> = file.lines().map(str::trim_end).collect();
    let blocks = fenced(&doc, "toml");
    assert!(blocks.len() > 10, "profiles.md lost its examples");
    for block in blocks {
        assert!(file.windows(block.len()).any(|w| w == block), "not in {PROFILE}:\n{}", block.join("\n"));
    }
}

/// Every key the built-in profile uses is named in profiles.md.
#[test]
fn every_profile_key_is_documented() {
    let file: toml::Table = read(PROFILE).parse().expect("the profile is TOML");
    let mut keys = BTreeSet::new();
    schema_keys(&file, &mut keys);
    let named = code_words(&read("docs/profiles.md"));
    let missing: Vec<&String> = keys.difference(&named).collect();
    assert!(missing.is_empty(), "profiles.md does not name {missing:?}");
}

/// The `set` paths in spec §8.10 are the paths the CLI has, no more and
/// no fewer.
#[test]
fn the_cli_paths_are_the_spec_table() {
    let spec = read("docs/spec.md");
    let section = &spec[spec.find("**Paths.**").expect("spec §8.10 has its paths")..];
    let section = &section[..section.find("\n## ").unwrap_or(section.len())];
    let mut documented = BTreeSet::new();
    for row in section.lines().filter(|l| l.starts_with("| `")) {
        let cell = row.split(" | ").next().unwrap();
        for span in cell.split('`').skip(1).step_by(2) {
            documented.insert(span.to_string());
        }
    }
    let p = audient_desk::profile::by_model("id14mk2").unwrap();
    let d = audient_desk::desk::Desk::factory(&p);
    let code: BTreeSet<String> = audient_desk::cli::paths::entries(&p, &d).into_iter().map(|e| e.pattern).collect();
    assert_eq!(documented, code);
}

const DOCS: [(&str, &str); 3] = [("spec", "docs/spec.md"), ("protocol", "docs/protocol-id14mk2.md"), ("profiles", "docs/profiles.md")];

/// The numbered headings of a doc: `## 5. Name` is 5, `### 5.1 Name` 5.1.
fn sections(doc: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for line in prose(doc).lines() {
        let title = line.trim_start_matches('#');
        if title.len() == line.len() || !title.starts_with(' ') {
            continue;
        }
        let number: String = title.trim_start().chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        let number = number.trim_end_matches('.');
        if !number.is_empty() {
            found.insert(number.to_string());
        }
    }
    found
}

/// A text as one line, without the comment marks a wrapped line begins
/// with: a citation may break between the document and the number.
fn unwrapped(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let line = line.trim_start();
        let line = ["///", "//!", "//", "#"].iter().find_map(|mark| line.strip_prefix(mark)).unwrap_or(line);
        out += line.trim();
        out.push(' ');
    }
    out
}

/// The document a word names, if it names one.
fn named_doc(word: &str) -> Option<&'static str> {
    let word = word.to_lowercase();
    let mut parts = word.split(|c: char| !c.is_ascii_alphanumeric());
    parts.find_map(|part| DOCS.iter().find(|(name, _)| *name == part).map(|(name, _)| *name))
}

/// Every section citation of a text as (document, number). The document is
/// the word before the sign; a number that only follows another, after a
/// comma, a dash, "and" or "or", is of the same document; anything else is
/// of `own`, the document the text is, and `None` outside the docs.
fn citations(text: &str, own: Option<&'static str>) -> Vec<(Option<&'static str>, String)> {
    let text = unwrapped(text);
    let mut found = Vec::new();
    let mut last: Option<(usize, Option<&'static str>)> = None;
    for (at, _) in text.match_indices('§') {
        let rest = &text[at + '§'.len_utf8()..];
        let mut number: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if number.is_empty() {
            continue;
        }
        let minor: String = rest[number.len()..].strip_prefix('.').unwrap_or("").chars().take_while(char::is_ascii_digit).collect();
        if !minor.is_empty() {
            number = format!("{number}.{minor}");
        }
        let before = &text[..at];
        let follows = last.filter(|(end, _)| {
            let between = before[*end..].split(|c: char| c.is_whitespace() || c == ',');
            between.filter(|word| !word.is_empty()).all(|word| matches!(word, "and" | "or" | "–"))
        });
        let doc = match before.split_whitespace().last().and_then(named_doc) {
            Some(doc) => Some(doc),
            None => follows.map_or(own, |(_, doc)| doc),
        };
        last = Some((at + '§'.len_utf8() + number.len(), doc));
        found.push((doc, number));
    }
    found
}

#[test]
fn a_citation_takes_its_document_from_the_word_before() {
    let sign = '§';
    let got =
        citations(&format!("as (spec {sign}6.2, {sign}6.3 and\n/// protocol {sign}11). See `docs/profiles.md` {sign}2; {sign}4."), None);
    let want = [(Some("spec"), "6.2"), (Some("spec"), "6.3"), (Some("protocol"), "11"), (Some("profiles"), "2"), (None, "4")];
    assert_eq!(got, want.map(|(doc, n)| (doc, n.to_string())));
    assert_eq!(citations(&format!("the range in {sign}3."), Some("protocol")), [(Some("protocol"), "3".to_string())]);
}

/// The tracked text a citation can stand in.
fn cited_from(dir: &Path, files: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            cited_from(&path, files);
        } else {
            files.push(path);
        }
    }
}

/// Every citation of a section, in the code, the tests, the assets and the
/// docs, names its document and a heading that document has.
#[test]
fn every_citation_resolves() {
    let root = root();
    let headings: Vec<(&str, BTreeSet<String>)> = DOCS.iter().map(|(name, path)| (*name, sections(&read(path)))).collect();
    let mut files = Vec::new();
    for dir in ["src", "tests", "examples", "assets", "docs"] {
        cited_from(&root.join(dir), &mut files);
    }
    files.extend(["AGENTS.md", "README.md", "flake.nix", "justfile", "install.sh", "Cargo.toml"].map(|f| root.join(f)));
    let mut wrong = Vec::new();
    let mut count = 0;
    for path in files {
        // Fonts and images are not text.
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let name = path.strip_prefix(&root).unwrap().display().to_string();
        let own = DOCS.iter().find(|(_, path)| *path == name).map(|(doc, _)| *doc);
        for (doc, number) in citations(&text, own) {
            count += 1;
            match doc {
                None => wrong.push(format!("{name}: {number} names no document")),
                Some(doc) => {
                    let known = &headings.iter().find(|(name, _)| *name == doc).unwrap().1;
                    if !known.contains(&number) {
                        wrong.push(format!("{name}: {doc} has no section {number}"));
                    }
                }
            }
        }
    }
    assert!(count > 300, "only {count} citations found: the search is broken");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
